"""Checks of tools/e2e-win-server.py against the Connect v2 vectors, then a signed exam walk through it."""
import hashlib
import hmac
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("e2e_win_server", ROOT / "tools" / "e2e-win-server.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
VECTORS = json.loads((ROOT / "fixtures" / "connect-v2-vectors.json").read_text())


class Vectors(unittest.TestCase):
    def test_state_proof_matches_the_vectors(self):
        key = VECTORS["state_answer"]["app_key"].encode()
        for case in VECTORS["state_answer"]["cases"]:
            message = module.state_message(
                VECTORS["state_answer"]["attempt_id"], case["state"], case["reason"], case["deadline"],
                case["server_time"], case["nonce"], case["allowed"])
            self.assertEqual(message, case["message"])
            self.assertEqual(module.hmac_hex(key, message), case["proof_value"])

    def test_attempt_signature_matches_the_vector(self):
        request = VECTORS["attempt_request"]
        self.assertEqual(module.hmac_hex(request["app_key"].encode(), request["message"]), request["signature_value"])

    def test_challenge_has_the_shape_the_app_accepts(self):
        challenge = module.make_challenge("http://127.0.0.1:1234")
        head, payload, tail = challenge.split(".")
        self.assertEqual((head, len(tail)), ("fpx1", 64))
        self.assertTrue(set(payload) <= set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"))


class Walk(unittest.TestCase):
    def setUp(self):
        self.key = b"e2e-key-0123456789abcdef0123456789abcdef"
        self.dir = tempfile.TemporaryDirectory()
        import socket
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            self.port = sock.getsockname()[1]
        self.proc = subprocess.Popen([sys.executable, str(ROOT / "tools" / "e2e-win-server.py"), "--port",
                                      str(self.port), "--key", self.key.decode(), "--log", self.dir.name + "/log"],
                                     stdout=subprocess.PIPE)
        self.proc.stdout.readline()
        self.base = f"http://127.0.0.1:{self.port}"
        self.device = "d" * 40

    def tearDown(self):
        self.proc.kill()
        self.proc.wait()
        self.dir.cleanup()

    def call(self, method, path, body=None, headers=None):
        request = urllib.request.Request(self.base + path, method=method, headers=headers or {},
                                         data=None if body is None else json.dumps(body).encode())
        try:
            with urllib.request.urlopen(request) as response:
                return response.status, dict(response.headers), response.read()
        except urllib.error.HTTPError as error:
            return error.code, dict(error.headers), error.read()

    def sign(self, message):
        return module.hmac_hex(self.key, message)

    def test_full_exam(self):
        status, headers, _ = self.call("GET", module.EXAM_PATH)
        challenge = headers["X-FairPlay-Exam"]
        self.assertEqual(status, 200)
        ts = int(time.time() * 1000)
        bad = self.call("POST", "/api/device/attempts", {"challenge": challenge, "device_id": self.device, "ts": ts, "signature": "0" * 64})
        self.assertEqual(bad[0], 403)
        status, _, raw = self.call("POST", "/api/device/attempts", {
            "challenge": challenge, "device_id": self.device, "ts": ts,
            "signature": self.sign(f"connect-attempt|{challenge}|{self.device}|{ts}")})
        self.assertEqual(status, 201)
        created = json.loads(raw)
        aid = created["attempt_id"]
        self.assertEqual(created["nonce"], str(ts))
        message = module.state_message(aid, "started", None, created["deadline"], created["server_time"], str(ts), [])
        self.assertEqual(created["proofs"], [self.sign(message)])
        auth = {"Authorization": "Bearer " + created["attempt_token"], "X-FairPlay-Device": self.device}
        beat_ts = int(time.time() * 1000)
        beat = f"{beat_ts}." + self.sign(f"devbeat|{aid}|{self.device}|{beat_ts}|1")
        status, _, raw = self.call("GET", f"/api/device/attempts/{aid}/state?nonce=abcdefgh12", headers={**auth, "X-FairPlay-Beat": beat})
        self.assertEqual((status, json.loads(raw)["state"]), (200, "started"))
        ticket_ts = int(time.time() * 1000)
        status, _, raw = self.call("POST", f"/api/device/attempts/{aid}/ticket", {
            "device_id": self.device, "ts": ticket_ts, "locked": True,
            "signature": self.sign(f"devticket|{aid}|{self.device}|{ticket_ts}|locked")}, auth)
        self.assertEqual(status, 200)
        ticket_url = json.loads(raw)["ticket_url"]
        status, headers, body = self.call("GET", ticket_url.removeprefix(self.base))
        self.assertEqual(status, 200)
        self.assertNotIn("X-FairPlay-Exam", headers)
        cookie = headers["Set-Cookie"].split(";")[0]
        self.assertIn(b"E2E exam", body)
        self.call("POST", "/test/answer", {"answer": "x"})
        self.call("POST", "/test/handin", {"answer": "x"})
        status, _, raw = self.call("GET", f"/api/device/attempts/{aid}/state?nonce=abcdefgh13", headers={**auth, "X-FairPlay-Beat": beat})
        self.assertEqual(json.loads(raw)["state"], "submitted")
        self.assertEqual(self.call("GET", "/test/status")[0], 200)
        self.assertTrue(cookie.startswith("fpsess="))


if __name__ == "__main__":
    unittest.main()
