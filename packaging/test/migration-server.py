#!/usr/bin/env python3
"""HTTPS stand-in for the exam server's update endpoints, used by packaging/test-migration.ps1.

  python migration-server.py --root <dir> --control <control.json> --log <requests.jsonl> --cert c.pem --key k.pem --port 18444

<root> holds one sub-folder per feed ("csharp-to-a", "a-to-b", ...), each with releases.win.json, the nupkg files and
optionally FairPlay-Windows-Setup.exe. The control file is re-read for every request, so the test can change the answer
while the apps run:

  {"feed": "a", "latest": "0.10.0", "min": "0.10.0", "setup": "FairPlay-Windows-Setup.exe",
   "corrupt_package_sha": false, "corrupt_setup_sha": false, "offline": false}

GET /api/app/update?platform=windows&version=<v>   the answer of docs/UPDATE-CONTRACT.md (never 426, ETag honoured)
GET /app/windows/<name>                            file from <root>/<feed>/ (Range and HEAD supported)
Everything else answers 404 (the apps then work offline). Each request is appended to --log as one JSON line.
"""
import argparse
import hashlib
import json
import os
import re
import ssl
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def flip(sha):
    return ("0" if sha[0] != "0" else "1") + sha[1:]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", required=True)
    ap.add_argument("--control", required=True)
    ap.add_argument("--log", required=True)
    ap.add_argument("--cert", required=True)
    ap.add_argument("--key", required=True)
    ap.add_argument("--port", type=int, default=18444)
    args = ap.parse_args()
    lock = threading.Lock()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(args.cert, args.key)

    def control():
        with open(args.control, "r", encoding="utf-8-sig") as handle:
            return json.load(handle)

    def log(entry):
        with lock, open(args.log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(entry) + "\n")

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def setup(self):
            # The TLS handshake runs in the connection's own thread: a browser's idle preconnect must not stall the server.
            try:
                self.request = context.wrap_socket(self.request, server_side=True)
            except Exception as error:
                log({"tls_handshake_failed": str(error), "peer": str(self.client_address[0])})
                raise
            super().setup()

        def reply(self, status, body=b"", content_type="application/json", extra=None):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            for key, value in (extra or {}).items():
                self.send_header(key, value)
            self.end_headers()
            if self.command != "HEAD" and body:
                self.wfile.write(body)

        def do_HEAD(self):
            self.do_GET()

        def do_GET(self):
            url = urlparse(self.path)
            ctl = control()
            log({"method": self.command, "path": self.path, "range": self.headers.get("Range", ""),
                 "agent": self.headers.get("User-Agent", ""), "version": self.headers.get("X-FairPlay-Version", ""),
                 "platform": self.headers.get("X-FairPlay-Platform", ""), "feed": ctl.get("feed", "")})
            if ctl.get("offline"):
                self.close_connection = True
                return
            feed_dir = os.path.join(args.root, ctl.get("feed", ""))
            if url.path == "/api/app/update":
                answer = {"platform": "windows"}
                if ctl.get("latest"):
                    answer["latest_version"] = ctl["latest"]
                if ctl.get("min"):
                    answer["min_version"] = ctl["min"]
                feed_file = os.path.join(feed_dir, "releases.win.json")
                if ctl.get("feed") and os.path.isfile(feed_file):
                    answer["feed_url"] = "/app/windows/"
                    with open(feed_file, "r", encoding="utf-8-sig") as handle:
                        assets = [a for a in json.load(handle).get("Assets", []) if a.get("Type") == "Full"]
                    answer["package_sha256"] = {
                        a["FileName"]: (flip(a["SHA256"].lower()) if ctl.get("corrupt_package_sha") else a["SHA256"].lower())
                        for a in assets
                    }
                setup = ctl.get("setup")
                if setup and os.path.isfile(os.path.join(feed_dir, setup)):
                    sha = sha256_of(os.path.join(feed_dir, setup))
                    answer["setup_url"] = f"https://127.0.0.1:{args.port}/app/windows/{setup}"
                    answer["setup_sha256"] = flip(sha) if ctl.get("corrupt_setup_sha") else sha
                body = json.dumps(answer).encode()
                etag = '"' + hashlib.sha256(body).hexdigest()[:16] + '"'
                if self.headers.get("If-None-Match") == etag:
                    return self.reply(304, extra={"ETag": etag})
                return self.reply(200, body, extra={"ETag": etag, "Cache-Control": "max-age=0"})
            if url.path.startswith("/app/windows/"):
                name = url.path[len("/app/windows/"):]
                path = os.path.join(feed_dir, name)
                if not NAME.match(name) or not os.path.isfile(path):
                    return self.reply(404, b"{}")
                size = os.path.getsize(path)
                start, end, status = 0, size - 1, 200
                m = re.match(r"bytes=(\d+)-(\d*)$", self.headers.get("Range", ""))
                if m:
                    start = int(m.group(1))
                    end = int(m.group(2)) if m.group(2) else size - 1
                    if start >= size:
                        return self.reply(416, extra={"Content-Range": f"bytes */{size}"})
                    end = min(end, size - 1)
                    status = 206
                self.send_response(status)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Length", str(end - start + 1))
                if status == 206:
                    self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
                self.end_headers()
                if self.command == "HEAD":
                    return
                with open(path, "rb") as handle:
                    handle.seek(start)
                    left = end - start + 1
                    while left > 0:
                        chunk = handle.read(min(65536, left))
                        if not chunk:
                            break
                        try:
                            self.wfile.write(chunk)
                        except (ConnectionError, ssl.SSLError):
                            return
                        left -= len(chunk)
                return
            return self.reply(404, b"{}")

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or 0)
            if length:
                self.rfile.read(min(length, 1 << 20))
            log({"method": "POST", "path": self.path})
            self.reply(404, b"{}")

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"READY {server.server_address[1]}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
