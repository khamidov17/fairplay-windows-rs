#!/usr/bin/env python3
"""Loopback test server that speaks the exam server's /api/app/update contract and serves the Velopack feed.

  python packaging/test/update-server.py --dir out/probe/0.9.2/velopack --port 18080 --log out/validation/server.log
         [--latest 0.9.2] [--min 0.9.2] [--corrupt-sha] [--no-range-after-first]

GET /api/app/update?platform=windows&version=<v>   -> JSON answer (never 426, same fields as docs/APP-UPDATE-CONTRACT.md)
GET /app/windows/<name>                              -> file from --dir (Range supported, HEAD supported)
The answer's package_sha256 comes from the feed (releases.win.json) unless --corrupt-sha flips one hex digit.
Writes "READY <port>" to stdout when listening; every request is appended to --log.
"""
import argparse
import json
import os
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")


def feed_release(directory):
    with open(os.path.join(directory, "releases.win.json"), "rb") as f:
        feed = json.load(f)
    full = [a for a in feed.get("Assets", []) if a.get("Type") == "Full"]
    if not full:
        sys.exit("no full asset in releases.win.json")
    return full[-1]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True)
    ap.add_argument("--port", type=int, default=0)
    ap.add_argument("--log", default="")
    ap.add_argument("--latest", default="")
    ap.add_argument("--min", default="")
    ap.add_argument("--corrupt-sha", action="store_true")
    args = ap.parse_args()
    asset = feed_release(args.dir)
    latest = args.latest or asset["Version"]
    sha = asset["SHA256"].lower()
    advertised = sha
    if args.corrupt_sha:
        advertised = ("0" if sha[0] != "0" else "1") + sha[1:]
    lock = threading.Lock()

    def log(line):
        if args.log:
            with lock, open(args.log, "a", encoding="utf-8") as f:
                f.write(line + "\n")

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def send_json(self, obj):
            body = json.dumps(obj).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "max-age=60")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

        def do_HEAD(self):
            self.do_GET()

        def do_GET(self):
            url = urlparse(self.path)
            log(f"{self.command} {self.path} range={self.headers.get('Range', '-')}")
            if url.path in ("/api/app/update", "/api/app/latest"):
                answer = {
                    "platform": "windows",
                    "latest_version": latest,
                    "feed_url": "/app/windows/",
                    "package_sha256": {asset["FileName"]: advertised},
                }
                if args.min:
                    answer["min_version"] = args.min
                return self.send_json(answer)
            if url.path.startswith("/app/windows/"):
                name = url.path[len("/app/windows/"):]
                path = os.path.join(args.dir, name)
                if not NAME.match(name) or not os.path.isfile(path):
                    self.send_error(404)
                    return
                size = os.path.getsize(path)
                start, end, status = 0, size - 1, 200
                m = re.match(r"bytes=(\d+)-(\d*)$", self.headers.get("Range", ""))
                if m:
                    start = int(m.group(1))
                    end = int(m.group(2)) if m.group(2) else size - 1
                    if start >= size:
                        self.send_response(416)
                        self.send_header("Content-Range", f"bytes */{size}")
                        self.send_header("Content-Length", "0")
                        self.end_headers()
                        return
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
                with open(path, "rb") as f:
                    f.seek(start)
                    left = end - start + 1
                    while left > 0:
                        chunk = f.read(min(65536, left))
                        if not chunk:
                            break
                        self.wfile.write(chunk)
                        left -= len(chunk)
                return
            self.send_error(404)

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"READY {server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
