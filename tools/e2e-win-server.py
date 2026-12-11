"""A small FairPlay Connect v2 server for the Windows end-to-end exam (.github/workflows/e2e.yml).

The private FairPlay server is not in this repository, so this file implements, from `fixtures/connect-v2-vectors.json`
and `docs/connect-session.md`, the half of the signed protocol the app talks to: attempt creation, the signed state
answers (HMAC proofs), the lock heartbeat, the locked ticket, leave, and an exam page the real WebView2 exam view loads.
It verifies every signature the app sends (a wrong signature is answered 403 and logged), so the run also proves that
the installed app signs correctly. It is a stand-in for the real server, not the real server.

Test-only control routes (`/test/...`) let the orchestrator read what happened and arm the hand-in. They are not part of
the protocol. The exam page answers a question by itself and, once armed, hands in by itself, so no keyboard or mouse
input has to be injected into the locked exam desktop.
"""
import argparse
import base64
import hashlib
import hmac
import json
import secrets
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

MAX_SKEW_MS = 60_000
EXAM_PATH = "/exam/e2e-1"


def hmac_hex(key, message):
    return hmac.new(key, message.encode(), hashlib.sha256).hexdigest()


def allowed_hash(allowed):
    entries = sorted({entry.lower() for entry in allowed})
    return hashlib.sha256(",".join(entries).encode()).hexdigest()


def state_message(aid, state, reason, deadline, server_time, nonce, allowed):
    return "|".join(
        ["devstate", aid, state, reason or "-", str(deadline), str(server_time), nonce, allowed_hash(allowed)]
    )


def b64url(raw):
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def make_challenge(origin):
    """`fpx1.<b64url payload>.<64 hex>`: the shape the app checks; this server accepts its own challenges only."""
    payload = b64url(
        json.dumps({"k": "k_e2e000000000", "e": EXAM_PATH, "n": b64url(secrets.token_bytes(16)),
                    "t": int(time.time()), "o": origin}, separators=(",", ":")).encode()
    )
    return f"fpx1.{payload}.{secrets.token_hex(32)}"


PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>FairPlay e2e exam</title></head>
<body style="font-family:sans-serif"><h1 id="title">E2E exam</h1>
<p id="status">loading</p>
<textarea id="answer" rows="4" cols="40"></textarea><br>
<button id="submit">Hand in</button>
<script>
const post = (path, body) => fetch(path, {method: "POST", headers: {"Content-Type": "application/json"},
  body: JSON.stringify(body || {})}).then(r => r.json());
const status = text => { document.getElementById("status").textContent = text; };
let answered = false, handed = false;
document.getElementById("submit").addEventListener("click", async () => {
  if (handed) return;
  handed = true;
  const answer = await post("/test/handin", {answer: document.getElementById("answer").value});
  status("handed in: " + answer.state);
});
async function tick() {
  try {
    if (!answered) {
      answered = true;
      // what an earlier run left in this browser profile (null when it was cleared), then this run's own marker
      const prior = localStorage.getItem("e2e-marker");
      const marker = "ls-" + crypto.randomUUID();
      localStorage.setItem("e2e-marker", marker);
      await post("/test/load", {prior_marker: prior, roundtrip: localStorage.getItem("e2e-marker") === marker});
      document.getElementById("answer").value = "the e2e answer";
      const answer = await post("/test/answer", {answer: "the e2e answer", href: location.pathname});
      status("answered: " + answer.state);
    }
    const command = await (await fetch("/test/command")).json();
    if (command.handin && !handed) document.getElementById("submit").click();
  } catch (error) { status("error " + error); }
  setTimeout(tick, 500);
}
tick();
</script></body></html>
"""

HOME = "<!doctype html><title>FairPlay e2e</title><p>e2e home</p>"
CHALLENGE_PAGE = "<!doctype html><title>e2e exam entry</title><p>Exam entry page. The app starts the exam from here.</p>"


class Server:
    def __init__(self, key, log_path):
        self.key = key
        self.origin = None
        self.lock = threading.Lock()
        self.log_path = log_path
        self.attempts = {}
        self.tickets = {}
        self.sessions = set()
        self.used_signatures = set()
        self.answers = []
        self.handin_armed = False
        self.beats = []
        self.rejected = []
        self.requests = 0
        self.paths = []
        self.loads = []
        self.cookie_requests = 0
        self.session_history = []

    def log(self, **fields):
        fields["t"] = round(time.time(), 3)
        with open(self.log_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(fields, sort_keys=True) + "\n")

    def deadline(self):
        return int(time.time()) + 3600

    def signed_state(self, attempt, nonce):
        server_time = int(time.time())
        body = {
            "state": attempt["state"], "reason": attempt["reason"], "max_minutes": 60,
            "deadline": attempt["deadline"], "server_time": server_time, "nonce": nonce, "allowed": [],
        }
        body["proofs"] = [hmac_hex(self.key, state_message(
            attempt["id"], attempt["state"], attempt["reason"], attempt["deadline"], server_time, nonce, []))]
        return body

    def fresh(self, ts):
        return isinstance(ts, int) and abs(int(time.time() * 1000) - ts) <= MAX_SKEW_MS

    def verify(self, name, message, signature):
        ok = isinstance(signature, str) and hmac.compare_digest(hmac_hex(self.key, message), signature)
        if not ok:
            self.rejected.append(name)
            self.log(event="bad-signature", route=name)
        return ok


def make_handler(server):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def send_bytes(self, status, body, content_type, headers=None):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            for name, value in (headers or {}).items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(body)

        def send_json(self, status, value):
            self.send_bytes(status, json.dumps(value).encode(), "application/json")

        def body_json(self):
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            try:
                value = json.loads(raw or b"{}")
            except ValueError:
                return None
            return value if isinstance(value, dict) else None

        def attempt_for(self, aid):
            attempt = server.attempts.get(aid)
            token = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
            device = self.headers.get("X-FairPlay-Device")
            if not attempt or not hmac.compare_digest(token, attempt["token"]) or device != attempt["device"]:
                return None
            return attempt

        def do_GET(self):
            self.route("GET")

        def do_POST(self):
            self.route("POST")

        def do_HEAD(self):
            self.send_bytes(200, b"", "text/html")

        def route(self, method):
            parts = urlsplit(self.path)
            path, query = parts.path, parse_qs(parts.query)
            server.origin = f"http://{self.headers.get('Host')}"
            with server.lock:
                server.requests += 1
                server.paths = (server.paths + [path])[-400:]
                server.log(event="request", method=method, path=path)
                self.dispatch(method, path, query)

        def dispatch(self, method, path, query):
            if path in ("/", "/student"):
                return self.send_bytes(200, HOME.encode(), "text/html; charset=utf-8")
            if path == "/api/health":
                return self.send_json(200, {"ok": True})
            if path == EXAM_PATH and method == "GET":
                return self.exam_page(query)
            if path == "/api/device/attempts" and method == "POST":
                return self.create_attempt()
            if path.startswith("/api/device/attempts/"):
                rest = path.removeprefix("/api/device/attempts/").split("/")
                if len(rest) == 2:
                    return self.attempt_route(method, rest[0], rest[1], query)
            if path.startswith("/test/"):
                return self.test_route(method, path)
            return self.send_json(404, {"detail": "not found"})

        def exam_page(self, query):
            ticket = (query.get("fp_ticket") or [""])[0]
            cookies = (self.headers.get("Cookie") or "")
            session = next((c.split("=", 1)[1] for c in cookies.split("; ") if c.startswith("fpsess=")), "")
            headers = {}
            if ticket:
                if ticket not in server.tickets:
                    server.log(event="bad-ticket")
                    return self.send_json(403, {"detail": "bad ticket"})
                attempt_id = server.tickets.pop(ticket)
                stale = bool(session) and session in server.session_history
                session = secrets.token_hex(16)
                server.sessions.add(session)
                server.session_history.append(session)
                server.loads.append({"stale_cookie": stale, "prior_marker": "unreported", "roundtrip": None})
                server.attempts[attempt_id]["redeemed"] = True
                server.handin_armed = False
                server.log(event="ticket-redeemed", attempt=attempt_id)
                headers["Set-Cookie"] = f"fpsess={session}; Path=/; Max-Age=3600; HttpOnly"
            if session and session in server.sessions:
                return self.send_bytes(200, PAGE.encode(), "text/html; charset=utf-8", headers)
            challenge = make_challenge(server.origin)
            return self.send_bytes(200, CHALLENGE_PAGE.encode(), "text/html; charset=utf-8",
                                   {"X-FairPlay-Exam": challenge})

        def create_attempt(self):
            body = self.body_json()
            if body is None:
                return self.send_json(422, {"detail": "bad body"})
            challenge, device, ts = body.get("challenge"), body.get("device_id"), body.get("ts")
            if not (isinstance(challenge, str) and isinstance(device, str) and server.fresh(ts)):
                return self.send_json(403, {"detail": "stale or malformed"})
            if not server.verify("attempt", f"connect-attempt|{challenge}|{device}|{ts}", body.get("signature")):
                return self.send_json(403, {"detail": "bad signature"})
            open_attempt = next((a for a in server.attempts.values()
                                 if a["device"] == device and a["state"] in ("started", "progress")), None)
            reentry = open_attempt is not None
            attempt = open_attempt or {
                "id": "da_" + secrets.token_hex(12), "token": secrets.token_urlsafe(32), "device": device,
                "state": "started", "reason": None, "deadline": server.deadline(), "redeemed": False,
                "tickets": 0, "beats": 0,
            }
            server.attempts[attempt["id"]] = attempt
            answer = server.signed_state(attempt, str(ts))
            answer.update(attempt_id=attempt["id"], attempt_token=attempt["token"], reentry=reentry)
            server.log(event="attempt", attempt=attempt["id"], reentry=reentry)
            return self.send_json(201, answer)

        def attempt_route(self, method, aid, action, query):
            attempt = self.attempt_for(aid)
            if attempt is None:
                return self.send_json(401, {"detail": "unknown attempt"})
            if action == "state" and method == "GET":
                nonce = (query.get("nonce") or [""])[0]
                beat = self.headers.get("X-FairPlay-Beat") or ""
                ts_text, _, proof = beat.partition(".")
                if not nonce or not ts_text.isdigit() or not server.fresh(int(ts_text)) or not server.verify(
                        "beat", f"devbeat|{aid}|{attempt['device']}|{ts_text}|1", proof):
                    return self.send_json(403, {"detail": "bad beat"})
                attempt["beats"] += 1
                server.beats.append(time.time())
                return self.send_json(200, server.signed_state(attempt, nonce))
            body = self.body_json() if method == "POST" else None
            if body is None:
                return self.send_json(422, {"detail": "bad body"})
            ts = body.get("ts")
            if not server.fresh(ts) or body.get("device_id") != attempt["device"]:
                return self.send_json(403, {"detail": "stale or malformed"})
            if action == "ticket":
                if body.get("locked") is not True or not server.verify(
                        "ticket", f"devticket|{aid}|{attempt['device']}|{ts}|locked", body.get("signature")):
                    return self.send_json(403, {"detail": "unlocked or bad signature"})
                if attempt["state"] in ("submitted", "ended"):
                    return self.send_json(409, {"detail": "over"})
                ticket = secrets.token_urlsafe(24)
                server.tickets[ticket] = aid
                attempt["tickets"] += 1
                return self.send_json(200, {"ticket": ticket, "ticket_url": f"{server.origin}{EXAM_PATH}?fp_ticket={ticket}"})
            if action == "leave":
                reason, nonce = body.get("reason"), body.get("nonce")
                signature = body.get("signature")
                if reason not in ("before_answering", "offline") or not isinstance(nonce, str) or not server.verify(
                        "leave", f"devleave|{aid}|{attempt['device']}|{ts}|{reason}", signature):
                    return self.send_json(403, {"detail": "bad leave"})
                if signature in server.used_signatures:
                    return self.send_json(409, {"detail": "repeat"})
                server.used_signatures.add(signature)
                if attempt["state"] in ("submitted", "ended") or (reason == "before_answering" and attempt["state"] != "started"):
                    return self.send_json(409, {"detail": "cannot leave"})
                attempt["state"], attempt["reason"] = "ended", "left_before_answering" if reason == "before_answering" else "left_offline"
                server.log(event="leave", attempt=aid, reason=reason)
                return self.send_json(200, server.signed_state(attempt, nonce))
            return self.send_json(404, {"detail": "not found"})

        def current(self):
            return list(server.attempts.values())[-1] if server.attempts else None

        def test_route(self, method, path):
            attempt = self.current()
            if path == "/test/command":
                if "fpsess=" in (self.headers.get("Cookie") or ""):
                    server.cookie_requests += 1
                return self.send_json(200, {"handin": server.handin_armed})
            if path == "/test/load" and method == "POST":
                body = self.body_json() or {}
                if server.loads:
                    server.loads[-1].update(prior_marker=body.get("prior_marker"), roundtrip=body.get("roundtrip"))
                return self.send_json(200, {"ok": True})
            if path == "/test/arm-handin" and method == "POST":
                server.handin_armed = (self.body_json() or {}).get("armed", True) is not False
                return self.send_json(200, {"armed": server.handin_armed})
            if path == "/test/status":
                return self.send_json(200, {
                    "attempt": attempt and {k: attempt[k] for k in ("id", "state", "reason", "redeemed", "tickets", "beats")},
                    "answers": server.answers, "rejected": server.rejected, "beats": len(server.beats),
                    "last_beat_age": round(time.time() - server.beats[-1], 2) if server.beats else None,
                    "requests": server.requests, "handin_armed": server.handin_armed,
                    "loads": server.loads, "cookie_requests": server.cookie_requests,
                    "attempt_count": len(server.attempts), "paths": server.paths,
                })
            if path == "/test/answer" and method == "POST":
                body = self.body_json() or {}
                if attempt and attempt["redeemed"] and attempt["state"] == "started":
                    attempt["state"] = "progress"
                server.answers.append({"kind": "answer", "text": str(body.get("answer", "")), "t": time.time()})
                return self.send_json(200, {"state": attempt["state"] if attempt else None})
            if path == "/test/handin" and method == "POST":
                body = self.body_json() or {}
                if attempt and attempt["state"] == "progress":
                    attempt["state"] = "submitted"
                server.answers.append({"kind": "handin", "text": str(body.get("answer", "")), "t": time.time()})
                return self.send_json(200, {"state": attempt["state"] if attempt else None})
            return self.send_json(404, {"detail": "not found"})

    return Handler


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--log", required=True)
    args = parser.parse_args()
    server = Server(args.key.encode(), args.log)
    httpd = ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(server))
    httpd.daemon_threads = True
    print(f"e2e server on 127.0.0.1:{args.port}", flush=True)
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
