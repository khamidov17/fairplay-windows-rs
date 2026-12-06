"""A small DKU OJ stand-in for the local FairPlay server (docs/dkuoj-bridge-v2.md).

It is a loopback HTTP server that answers FairPlay's signed fp->oj calls (installation handshake, exam list, exam
package) with signed answers, so the unmodified FairPlay server syncs one exam and its editors exactly as it would from a
real DKU OJ. The signature rules are written out here independently of the server's own signing module.

It also plays the OJ side of a native exam: it signs device contexts (active, released) with its own Ed25519 key. The real
DKU OJ is not part of the FairPlay repository, so those contexts are a harness stand-in in the captured wire format that
`fp_core::native_trust` verifies (fixtures/native-oj-vectors.json).
"""
import base64
import hashlib
import hmac
import http.server
import json
import threading
import time
import uuid
from datetime import datetime, timedelta, timezone
from urllib.parse import urlsplit

TOKEN = "e2e-fairplay-shared-token-0123456789abcdef"
INSTALLATION = str(uuid.uuid4())
EXAM_KEY = "e2e-native-exam"
TEACHER = "teacher"
STUDENT = "alice"


def _key(direction):
    return hmac.new(TOKEN.encode(), f"fairplay-bridge v2 {direction}".encode(), hashlib.sha256).digest()


def canonical(method, path, ts, nonce, acting, body):
    return "\n".join(["v2", method, path, str(ts), nonce, acting or "", hashlib.sha256(body).hexdigest()])


def sign_oj_to_fp(method, path, body=b"", acting=None, nonce=None):
    """Headers of a DKU OJ -> FairPlay call (the professor's tab asks for a native exit code)."""
    ts = int(time.time())
    nonce = nonce or uuid.uuid4().hex
    sig = hmac.new(_key("oj->fp"), canonical(method, path, ts, nonce, acting, body).encode(), hashlib.sha256).hexdigest()
    headers = {"X-FP-Timestamp": str(ts), "X-FP-Nonce": nonce, "X-FP-Signature": sig}
    if acting:
        headers["X-FP-Acting-User"] = acting
    return headers


def iso(moment):
    return moment.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


class FakeOj:
    def __init__(self):
        now = datetime.now(timezone.utc)
        self.start = now + timedelta(hours=1)
        self.end = now + timedelta(hours=3)
        self.calls = []
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start_serving(self):
        self.thread.start()

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)

    def listing(self):
        return {
            "key": EXAM_KEY, "name": "E2E native exam", "course": {"id": 12, "name": "CS 101"},
            "audience": {"mode": "classes", "confirmed": True, "class_ids": [31], "organization_ids": [], "selected_only": False},
            "classes": [{"id": 31, "name": "CS 101 Section A"}],
            "start_time": iso(self.start), "end_time": iso(self.end), "time_limit_seconds": 5400,
            "results_hidden": True, "package_version": "e2e0001", "removed": False,
            "settings": {"calculator": "scientific", "open_book": False, "websites": [], "strong_lock": True,
                         "resume_needs_approval": True, "review": "answers_and_results", "review_updated_at": None},
            "editors": [{"username": TEACHER, "first_name": "Demo", "last_name": "Teacher", "email": "t@x.edu"}],
            "roster": [{"username": STUDENT, "first_name": "Alice", "last_name": "Chen", "email": "a@x.edu", "extra_time_seconds": 0}],
            "updated_at": iso(datetime.now(timezone.utc)),
        }

    def package(self):
        return {
            "audience": {"mode": "classes", "confirmed": True, "class_ids": [31], "organization_ids": [], "selected_only": False},
            "key": EXAM_KEY, "package_version": "e2e0001", "total_points": 10, "description_md": "Closed book.",
            "questions": [{"id": "p000125", "order": 1, "label": "Q1", "title": "Fill", "type": "fill_blank", "points": 10,
                           "partial": True, "statement_md": "A ___ maps keys to values.",
                           "fill_blank": {"blanks": [{"index": 0, "points": 10}], "case_sensitive": False}}],
            "assets": [],
        }

    def _handler(self):
        oj = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                return

            def do_GET(self):
                self.answer()

            def do_POST(self):
                self.answer()

            def answer(self):
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length) if length else b""
                raw_path = self.path
                ts, nonce = self.headers.get("X-FP-Timestamp", ""), self.headers.get("X-FP-Nonce", "")
                expected = hmac.new(_key("fp->oj"), canonical(self.command, raw_path, ts, nonce, "", body).encode(), hashlib.sha256).hexdigest()
                valid = ts.isdigit() and abs(time.time() - int(ts)) <= 60 and len(nonce) == 32 and hmac.compare_digest(
                    expected, self.headers.get("X-FP-Signature", ""))
                parts = urlsplit(raw_path)
                oj.calls.append(f"{self.command} {parts.path}")
                if not valid:
                    status, payload = 401, {"detail": "bad signature"}
                elif f"installation_id={INSTALLATION}" not in parts.query:
                    status, payload = 409, {"detail": "wrong installation"}
                elif parts.path == "/api/fairplay/v1/installation":
                    status, payload = 200, {"protocol": 1, "installation_id": INSTALLATION, "request_nonce": nonce}
                elif parts.path == "/api/fairplay/v1/exams":
                    status, payload = 200, {"exams": [oj.listing()], "next_page": None, "server_time": iso(datetime.now(timezone.utc))}
                elif parts.path == f"/api/fairplay/v1/exams/{EXAM_KEY}/package":
                    status, payload = 200, oj.package()
                elif parts.path == f"/api/fairplay/v1/exams/{EXAM_KEY}/results":
                    status, payload = 200, {"results": [], "next_page": None, "server_time": iso(datetime.now(timezone.utc))}
                else:
                    status, payload = 404, {"detail": "not found"}
                data = json.dumps(payload, separators=(",", ":")).encode()
                # The answer is signed with the request nonce as the acting-user field (the server checks this).
                response_ts = int(time.time())
                response_nonce = uuid.uuid4().hex
                sig = hmac.new(_key("oj->fp"), canonical(f"RESPONSE {self.command} {status}", raw_path, response_ts,
                                                          response_nonce, nonce, data).encode(), hashlib.sha256).hexdigest()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("X-FP-Timestamp", str(response_ts))
                self.send_header("X-FP-Nonce", response_nonce)
                self.send_header("X-FP-Acting-User", nonce)
                self.send_header("X-FP-Signature", sig)
                self.end_headers()
                self.wfile.write(data)

        return Handler


# ---------------------------------------------------------------- native contexts (the DKU OJ side of a native exam)
def oj_signing_key():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    return Ed25519PrivateKey.generate()


def public_b64(key):
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
    return base64.b64encode(key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)).decode()


def native_context(key, *, nonce, device, session, user, contest, state, now, lock=None, deadline=None, hold=None,
                   lease=45, expires=60, sites=None):
    payload = {"v": 2, "nonce": nonce, "expires": now + expires, "session": session, "device": device, "user": user,
               "contest": contest, "participation": "p-" + user, "state": state, "lease_until": now + lease}
    if lock:
        payload["lock"] = lock
    if deadline is not None:
        payload["deadline"] = deadline
    if sites is not None:
        payload["sites"] = sites
    if hold is not None:
        payload["hold"] = hold
    raw = json.dumps(payload, separators=(",", ":")).encode()
    return json.dumps({"payload": base64.b64encode(raw).decode(),
                       "signature": base64.b64encode(key.sign(raw)).decode()})
