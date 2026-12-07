import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import hmac
import ipaddress
import json
import os
from pathlib import Path
import queue
import secrets
import shutil
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request



ROOT = Path(__file__).resolve().parent.parent
MAX_BODY = 256 * 1024


def b64(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def unb64(raw):
    return base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4))


def mac(key, message):
    return hmac.new(key, message.encode(), hashlib.sha256).hexdigest()


def derive(secret, info):
    key = hmac.new(bytes(32), secret, hashlib.sha256).digest()
    return hmac.new(key, info + b"\x01", hashlib.sha256).digest()


def tls_files(folder):
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID

    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "FairPlay local test")])
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(datetime.now(timezone.utc) - timedelta(minutes=1))
        .not_valid_after(datetime.now(timezone.utc) + timedelta(days=1))
        .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]), False)
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), True)
        .sign(key, hashes.SHA256())
    )
    key_path, cert_path = folder / "tls.key", folder / "tls.pem"
    key_path.write_bytes(key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    key_path.chmod(0o600)
    cert_path.write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    return key_path, cert_path


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise RuntimeError("fixture refuses redirects")


class Driver:
    def __init__(self, binary):
        self.process = subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.answers = queue.Queue()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        while True:
            line = self.process.stdout.readline(MAX_BODY + 1)
            if not line or len(line) > MAX_BODY:
                self.answers.put(None)
                return
            self.answers.put(line)

    def call(self, command, expected_error=None, **fields):
        self.process.stdin.write(json.dumps({"command": command, **fields}) + "\n")
        self.process.stdin.flush()
        try:
            line = self.answers.get(timeout=15)
        except queue.Empty:
            raise RuntimeError("lifecycle driver timed out") from None
        if line is None:
            raise RuntimeError("lifecycle driver exited or exceeded response bound")
        answer = json.loads(line)
        if answer.get("error") != expected_error:
            raise AssertionError(f"lifecycle {command}: {answer.get('error', 'missing expected error')}")
        return answer

    def stop(self):
        failures = []
        try:
            self.process.stdin.close()
        except BaseException as error:
            failures.append(error)
        try:
            self.process.wait(timeout=3)
        except BaseException as error:
            if not isinstance(error, subprocess.TimeoutExpired):
                failures.append(error)
            try:
                self.process.kill()
            except BaseException as error:
                failures.append(error)
            try:
                self.process.wait(timeout=3)
            except BaseException as error:
                failures.append(error)
        try:
            self.reader.join(timeout=1)
            if self.reader.is_alive():
                raise RuntimeError("lifecycle driver output reader did not stop")
            self.process.stdout.close()
        except BaseException as error:
            failures.append(error)
        if failures:
            for error in failures[1:]:
                failures[0].add_note(f"additional driver cleanup failure: {type(error).__name__}")
            raise failures[0]


class Fixture:
    def __init__(self, source, harness, folder, scheme, students=(), env_extra=None):
        if not isinstance(students, (tuple, list)) or len(students) > 16:
            raise ValueError("invalid fixture student list")
        seen = {"owner"}
        for student in students:
            if not isinstance(student, str) or not 3 <= len(student) <= 32 or not student.isascii() or not all(c.isalnum() or c in "_-" for c in student) or student.lower() in seen:
                raise ValueError("invalid fixture student list")
            seen.add(student.lower())
        self.harness, self.folder, self.scheme = harness, folder, scheme
        self.key, self.password = secrets.token_hex(32), secrets.token_hex(16)
        self.last_ts, self.results = 0, []
        self.process = None
        self.driver = None
        self.log = None
        self.device = "rust-e2e-" + secrets.token_hex(16)
        folder.mkdir()
        copied = folder / "server"
        copied.mkdir()
        shutil.copytree(source / "server" / "app", copied / "app", ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
        shutil.copytree(source / "server" / "tools", copied / "tools", ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
        manifest = {str(p.relative_to(copied)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(copied.rglob("*.py"))}
        (folder / "source-sha256.json").write_text(json.dumps(manifest, indent=2))
        (folder / "static").mkdir()
        (folder / "static" / "index.html").write_text("<!doctype html><title>Local fixture</title>")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
        self.base = f"{scheme}://127.0.0.1:{port}"
        env = {
            "PATH": os.defpath,
            **({"SYSTEMROOT": os.environ["SYSTEMROOT"]} if "SYSTEMROOT" in os.environ else {}),
            "PYTHONDONTWRITEBYTECODE": "1",
            "PYTHONUNBUFFERED": "1",
            "DATABASE_URL": f"sqlite+aiosqlite:///{folder / 'test.db'}",
            "REDIS_URL": "",
            "PROCTORA_SECRET": secrets.token_hex(32),
            "FAIRPLAY_APP_KEY": self.key,
            "FAIRPLAY_INITIAL_USERS": ";".join([f"owner:{self.password}:Local Owner:teacher"] + [f"{student}:{self.password}:Local Student:student" for student in students]),
            "FAIRPLAY_DEV_ADMINS": "owner",
            "FAIRPLAY_DEV": "1",
            "FAIRPLAY_SEED_DEMO": "0",
            "FAIRPLAY_SINGLE_PROCESS": "1",
            "FAIRPLAY_FEATURES": "connect",
            "FAIRPLAY_APP_UPDATE_GITHUB": "off",
            "FAIRPLAY_PUBLIC_URL": self.base,
            "FAIRPLAY_UPLOADS_DIR": str(folder / "uploads"),
            "PROCTORA_STATIC_DIR": str(folder / "static"),
            "FAIRPLAY_CONNECT_SRC_DIR": str(folder / "no-connector-source"),
            "FAIRPLAY_CONNECT_PKG_DIR": str(folder / "packages"),
            "FAIRPLAY_LATEST_APP_VERSION_WINDOWS": "0.9.0",
            "MIN_APP_VERSION_WINDOWS": "0.8.9",
            "FAIRPLAY_APP_UPDATE_URL_WINDOWS": "/app/windows/",
            "FAIRPLAY_APP_UPDATE_SETUP_URL_WINDOWS": "/app/windows/Setup.exe",
            "FAIRPLAY_APP_UPDATE_SHA256_WINDOWS": "ab" * 32,
            "FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS": json.dumps({"FairPlay.Exam-0.9.0-full.nupkg": "cd" * 32}),
            "FP_TEST_PORT": str(port),
        }
        env.update(env_extra or {})
        context = None
        if scheme == "https":
            key, cert = tls_files(folder)
            env.update(FP_TEST_TLS_KEY=str(key), FP_TEST_TLS_CERT=str(cert))
            context = ssl.create_default_context(cafile=str(cert))
        self.http = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(), urllib.request.HTTPSHandler(context=context))
        self.log = (folder / "server.log").open("wb")
        try:
            self.process = subprocess.Popen([sys.executable, str(ROOT / "tools" / "local-server.py")], cwd=copied, env=env, stdout=self.log, stderr=subprocess.STDOUT)
        except BaseException:
            self.log.close()
            raise

    def stop(self):
        try:
            if self.driver is not None:
                self.driver.stop()
        finally:
            try:
                if self.process is not None and self.process.poll() is None:
                    self.process.terminate()
                    try:
                        self.process.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        self.process.kill()
                        self.process.wait(timeout=8)
            finally:
                if self.log:
                    self.log.close()

    def wait(self):
        until = time.monotonic() + 40
        while time.monotonic() < until:
            if self.process.poll() is not None:
                raise RuntimeError(f"server exited; inspect {self.folder / 'server.log'}")
            try:
                status, _, _ = self.request("/api/health")
                if status == 200:
                    return
            except (OSError, urllib.error.URLError):
                pass
            time.sleep(0.1)
        raise RuntimeError("local server did not start")

    def request(self, path, body=None, headers=None, raw=False, method=None):
        if not path.startswith("/") or path.startswith("//"):
            raise ValueError("fixture requires relative API paths")
        data = body if isinstance(body, bytes) else json.dumps(body, separators=(",", ":")).encode() if body is not None else None
        req = urllib.request.Request(self.base + path, data=data, headers={"Content-Type": "application/json", "User-Agent": "FairPlay/0.9.0 (Windows)", **(headers or {})}, method=method)
        try:
            response = self.http.open(req, timeout=5)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            payload = response.read(MAX_BODY + 1)
            if len(payload) > MAX_BODY:
                raise RuntimeError("oversized fixture answer")
            return response.status, payload if raw else json.loads(payload), response.headers

    def rust(self, command, expect=True, **fields):
        result = subprocess.run([str(self.harness)], input=json.dumps({"command": command, **fields}), text=True, capture_output=True, timeout=10)
        output = json.loads(result.stdout)
        if output.get("ok") is not expect or result.returncode != (0 if expect else 2):
            raise AssertionError(f"Rust {command} failed: {output.get('error', 'unexpected result')}")
        return output

    def check(self, name, condition):
        if not condition:
            raise AssertionError(name)
        self.results.append(name)
        print(f"PASS {self.scheme}: {name}", flush=True)

    def ts(self):
        self.last_ts = max(int(time.time() * 1000), self.last_ts + 1)
        return self.last_ts

    def sign(self, kind, **fields):
        fields.update(kind=kind, device_id=self.device, ts=self.ts())
        result = self.rust("sign-connect-request", key=self.key, request=fields)
        return fields, result

    def site_call(self, route, body):
        path = "/api/connect/v1/" + route
        data = json.dumps(body, separators=(",", ":")).encode()
        ts, nonce = str(int(time.time())), secrets.token_hex(16)
        message = f"v1\nPOST\n{path}\n{ts}\n{nonce}\n{hashlib.sha256(data).hexdigest()}"
        headers = {"X-FPC-Key": self.kid, "X-FPC-Timestamp": ts, "X-FPC-Nonce": nonce, "X-FPC-Signature": mac(derive(self.secret, b"fairplay-connect v1 site->fp"), message)}
        status, raw, answer_headers = self.request(path, data, headers, raw=True)
        proof = mac(derive(self.secret, b"fairplay-connect v1 fp->site"), f"v1\n{status}\n{nonce}\n{hashlib.sha256(raw).hexdigest()}")
        if not hmac.compare_digest(answer_headers.get("X-FPC-Response-Signature", ""), proof):
            raise AssertionError("invalid connector response proof")
        return status, json.loads(raw)

    def challenge(self, exam):
        payload = b64(json.dumps({"k": self.kid, "e": exam, "n": b64(secrets.token_bytes(16)), "t": int(time.time()), "o": self.origin}, separators=(",", ":")).encode())
        return f"fpx1.{payload}." + mac(derive(self.secret, b"fairplay-connect v2 exam challenge"), "v2-challenge\n" + payload)

    def attempt_response(self, exam, device=None):
        challenge = self.challenge(exam)
        ts = self.ts()
        device = self.device if device is None else device
        signed = self.rust("sign-connect-request", key=self.key, request={"kind": "attempt", "challenge": challenge, "device_id": device, "ts": ts})
        status, answer, _ = self.request("/api/device/attempts", {"challenge": challenge, "device_id": device, "ts": ts, "signature": signed["signature"]})
        return status, answer, ts

    def attempt(self, exam):
        status, answer, ts = self.attempt_response(exam)
        self.check(f"signed attempt creation (HTTP {status})", status == 201 and "ticket_url" not in answer)
        aid, token = answer["attempt_id"], answer["attempt_token"]
        self.rust("verify-connect-attempt", aid=aid, ts=ts, response=answer, key=self.key)
        return {"aid": aid, "token": token, "exam": exam, "initial": answer, "ts": ts}

    def auth(self, attempt):
        return {"Authorization": "Bearer " + attempt["token"], "X-FairPlay-Device": self.device}

    def state(self, attempt):
        fields, signed = self.sign("beat", aid=attempt["aid"])
        nonce = secrets.token_hex(16)
        status, answer, _ = self.request(f"/api/device/attempts/{attempt['aid']}/state?nonce={nonce}", headers={**self.auth(attempt), "X-FairPlay-Beat": signed["beat_header"]})
        self.check("signed state and lock heartbeat", status == 200)
        verified = self.rust("verify-connect-state", aid=attempt["aid"], nonce=nonce, response=answer, key=self.key)
        return answer, nonce, verified

    def decision(self, attempt, answer, nonce, now=0):
        return self.rust("evaluate-exit", locked_at_ms=0, now_ms=now, signed={"aid": attempt["aid"], "nonce": nonce, "response": answer, "key": self.key, "received_at_ms": 0})["decision"]

    def leave(self, attempt, reason):
        fields, signed = self.sign("leave", aid=attempt["aid"], reason=reason)
        nonce = secrets.token_hex(16)
        status, answer, _ = self.request(f"/api/device/attempts/{attempt['aid']}/leave", {"device_id": self.device, "nonce": nonce, "reason": reason, "ts": fields["ts"], "signature": signed["signature"]}, self.auth(attempt))
        if status == 200:
            self.rust("verify-connect-state", aid=attempt["aid"], nonce=nonce, response=answer, key=self.key)
        return status, answer, nonce

    def transport(self, request, now, response_override=None):
        if response_override is None:
            headers = {"X-FairPlay-Device": request["device_id"]}
            if request["bearer"]:
                headers["Authorization"] = "Bearer " + request["bearer"]
            if request["beat"]:
                headers["X-FairPlay-Beat"] = request["beat"]
            status, body, _ = self.request("/" + request["path"], request["body"], headers)
        else:
            status, body = response_override
        return self.driver.call("reply", id=request["id"], status=status, body=body, wall_seconds=int(time.time()), now_ms=now)

    def lifecycle(self):
        binary = self.harness.with_name("connect-driver" + self.harness.suffix)
        self.driver = Driver(binary)
        driver = self.driver
        driver.call("init", device_id=self.device + "-lifecycle", key=self.key)

        def start(exam, now):
            request = driver.call("create", page=self.origin + exam, challenge=self.challenge(exam), wall_ms=self.ts(), now_ms=now)["request"]
            self.transport(request, now)
            self.check("coordinator awaits real lock acknowledgement", driver.call("inspect", now_ms=now)["phase"] == "AwaitingLock")
            driver.call("ticket", expected_error="NotLocked", wall_ms=self.ts(), now_ms=now)
            driver.call("lock", now_ms=now)

        start("/lifecycle/progress", 0)
        request = driver.call("ticket", wall_ms=self.ts(), now_ms=0)["request"]
        url = self.transport(request, 0)["load"]
        ticket = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["fp_ticket"][0]
        ref = b64(hashlib.sha256(b"/lifecycle/progress").digest())[:22]
        status, redeemed = self.site_call("redeem", {"ticket": ticket, "exam": ref})
        self.check("coordinator-generated ticket is accepted", status == 200)
        session = {"session": redeemed["session"], "exam": ref}
        self.check("coordinator exam records progress", self.site_call("progress", session)[0] == 200)
        request = driver.call("poll", wall_ms=self.ts(), now_ms=1000)["request"]
        self.transport(request, 1000)
        self.check("coordinator refuses progress Exit", driver.call("inspect", now_ms=1000)["decision"]["kind"] == "refuse")
        self.site_call("submitted", {**session, "source": "kit", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()})
        request = driver.call("poll", wall_ms=self.ts(), now_ms=6000)["request"]
        result = self.transport(request, 6000)
        self.check("coordinator accepts signed hand-in once", result["release"]["reason"] == "Submitted")
        self.check("coordinator retains ownership until release acknowledgement", driver.call("inspect", now_ms=6000)["phase"] == "Releasing")
        driver.call("released")
        driver.call("reply", expected_error="Stale", id=request["id"], status=429, now_ms=6000)
        self.check("late response cannot affect released attempt", driver.call("inspect", now_ms=6000)["phase"] == "Idle")

        start("/lifecycle/early", 10_000)
        self.check("coordinator requires ten-second confirmation", driver.call("confirm", now_ms=10_000)["earliest_ms"] == 20_000)
        driver.call("leave", expected_error="NotReady", wall_ms=self.ts(), now_ms=19_999)
        request = driver.call("leave", wall_ms=self.ts(), now_ms=20_000)["request"]
        self.check("coordinator verifies early leave receipt", self.transport(request, 20_000)["release"]["reason"] == "LeftBeforeAnswering")
        driver.call("released")

        start("/lifecycle/offline", 30_000)
        self.check("coordinator offline threshold uses monotonic time", driver.call("inspect", now_ms=89_999)["decision"]["kind"] == "confirm" and driver.call("inspect", now_ms=90_000)["decision"]["kind"] == "offline")
        driver.call("store-failure", enabled=True)
        driver.call("confirm", now_ms=90_000)
        request = driver.call("leave", wall_ms=self.ts(), now_ms=90_000)["request"]
        driver.call("reply", expected_error="Store(Unavailable)", id=request["id"], status=None, now_ms=98_000, wall_seconds=int(time.time()))
        self.check("failed pending save refuses offline release", driver.call("inspect", now_ms=98_000)["phase"] == "Locked")
        driver.call("store-failure", enabled=False)
        driver.call("confirm", now_ms=98_000)
        request = driver.call("leave", wall_ms=self.ts(), now_ms=98_000)["request"]
        result = self.transport(request, 106_000, (None, None))
        self.check("pending record precedes simulated offline release", result["release"]["reason"] == "LeftOffline" and driver.call("inspect", now_ms=106_000)["pending_count"] == 1)
        driver.call("released")
        driver.call("create", expected_error="PendingLeaves", page=self.origin + "/blocked", challenge=self.challenge("/blocked"), wall_ms=self.ts(), now_ms=106_000)
        request = driver.call("pending", wall_ms=self.ts(), now_ms=106_000)["request"]
        self.transport(request, 106_000)
        self.check("actual server acknowledges coordinator pending replay", driver.call("inspect", now_ms=106_000)["pending_count"] == 0)
        start("/lifecycle/offline", 107_000)
        self.check("new attempt starts only after replay and reports reentry", driver.call("inspect", now_ms=107_000)["reentry"] is True)

    def exam_switch(self, teacher, exam):
        path = f"/api/connect/exams/{exam['id']}"
        end = (datetime.now(timezone.utc) + timedelta(minutes=20)).replace(microsecond=0)
        start = end - timedelta(minutes=10)
        status, updated, _ = self.request(path, {"starts_at": start.isoformat(), "ends_at": end.isoformat()}, teacher, method="PATCH")
        self.check("teacher sets exam times through audited API", status == 200 and updated["times_source"] == "teacher")
        a = self.attempt(exam["key"])
        answer, nonce, verified = self.state(a)
        self.check("future start permits creation and signed deadline is capped at teacher end", verified["state"] == "started" and answer["deadline"] == int(end.timestamp()))
        fields, signed = self.sign("ticket", aid=a["aid"])
        status, ticket, _ = self.request(f"/api/device/attempts/{a['aid']}/ticket", {"device_id": self.device, "ts": fields["ts"], "locked": True, "signature": signed["signature"]}, self.auth(a))
        self.check("switch scenario receives locked ticket", status == 200)
        ticket_value = urllib.parse.parse_qs(urllib.parse.urlsplit(ticket["ticket_url"]).query)["fp_ticket"][0]
        ref = b64(hashlib.sha256(a["exam"].encode()).digest())[:22]
        status, redeemed = self.site_call("redeem", {"ticket": ticket_value, "exam": ref})
        self.check("switch scenario redeems ticket", status == 200)
        session = {"session": redeemed["session"], "exam": ref}
        self.check("switch scenario records answers before protection change", self.site_call("progress", session)[0] == 200)
        status, updated, _ = self.request(path, {"protected": False}, teacher, method="PATCH")
        self.check("teacher switches off exam protection", status == 200 and updated["protected"] is False)
        answer, nonce, verified = self.state(a)
        self.check("turning protection off cannot release an active progressed attempt", verified["state"] == "progress" and self.decision(a, answer, nonce) == "refuse")
        status, refusal, _ = self.attempt_response(exam["key"], self.device + "-new")
        self.check("off exam refuses a different device", status == 409 and refusal.get("code") == "exam_off")
        resumed = self.attempt(exam["key"])
        self.check("same device reuses its active attempt while protection is off", resumed["aid"] == a["aid"])
        status, updated, _ = self.request(path, {"protected": True, "starts_at": None, "ends_at": (datetime.now(timezone.utc) - timedelta(minutes=1)).isoformat()}, teacher, method="PATCH")
        self.check("teacher moves end time for future attempts", status == 200 and updated["protected"] is True)
        status, refusal, _ = self.attempt_response(exam["key"], self.device + "-late")
        self.check("past teacher end refuses a new device with exam_ended", status == 409 and refusal.get("code") == "exam_ended")
        answer, nonce, verified = self.state(resumed)
        self.check("existing attempt retains its signed original deadline after settings change", verified["state"] == "progress" and answer["deadline"] == int(end.timestamp()) and self.decision(resumed, answer, nonce) == "refuse")
        status, _ = self.site_call("submitted", {**session, "source": "kit", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()})
        self.check("existing switched attempt still accepts hand-in", status == 200)
        answer, nonce, verified = self.state(resumed)
        self.check("only the signed hand-in releases switched attempt", verified["state"] == "submitted" and self.decision(resumed, answer, nonce) == "unlock")

    def run(self):
        self.wait()
        status, login, _ = self.request("/api/auth/login", {"username": "owner", "password": self.password})
        self.check("local owner seeded", status == 200)
        self.origin = f"{self.scheme}://exam.example.test"
        status, site, _ = self.request("/api/dev/sites", {"origin": self.origin}, {"Authorization": "Bearer " + login["token"]})
        self.check("connected exam origin registered", status == 201)
        key = json.loads(unb64(site["connect_key"].split(".", 1)[1]))
        self.kid, self.secret = key["k"], unb64(key["s"])
        self.check("connector ping accepted", self.site_call("ping", {"mode": "report", "version": "2.0.0"})[0] == 200)
        self.check("connector self-test accepted", self.site_call("test", {"version": "2.0.0"})[0] == 200)
        teacher = {"Authorization": "Bearer " + login["token"]}
        keys = ["/exam/progress", "/exam/early", "/exam/offline", "/lifecycle/progress", "/lifecycle/early", "/lifecycle/offline", "/exam/switch"]
        status, catalog, _ = self.request("/api/connect/exams", headers=teacher)
        switch_exam = None
        if status == 200:
            self.check("connector discovers local fixture exam pages", self.site_call("ping", {"version": "2.0.0", "exam_keys": keys})[0] == 200)
            status, catalog, _ = self.request("/api/connect/exams", headers=teacher)
            exams = [exam for exam in catalog["exams"] if exam["site_origin"] == self.origin and exam["key"] in keys]
            self.check("teacher dashboard lists all fixture exams", status == 200 and len(exams) == len(keys))
            switch_exam = next(exam for exam in exams if exam["key"] == "/exam/switch")
            status, refusal, _ = self.attempt_response(switch_exam["key"])
            self.check("newly discovered exam defaults off and refuses creation", switch_exam["protected"] is False and status == 409 and refusal.get("code") == "exam_off")
            for exam in exams:
                status, updated, _ = self.request(f"/api/connect/exams/{exam['id']}", {"protected": True}, teacher, method="PATCH")
                self.check("teacher activates fixture exam protection", status == 200 and updated["protected"] is True)
        elif status == 404:
            with sqlite3.connect(self.folder / "test.db") as db:
                columns = {row[1] for row in db.execute("PRAGMA table_info(connect_exams)")}
            if "protected" in columns:
                self.check("connector discovers local fixture exam pages", self.site_call("ping", {"version": "2.0.0", "exam_keys": keys})[0] == 200)
                with sqlite3.connect(self.folder / "test.db") as db:
                    placeholders = ",".join("?" for _ in keys)
                    rows = db.execute(f"SELECT id FROM connect_exams WHERE key IN ({placeholders})", keys).fetchall()
                    self.check("isolated database contains all fixture exams", len(rows) == len(keys))
                    db.execute(f"UPDATE connect_exams SET protected = 1 WHERE key IN ({placeholders})", keys)
                self.check("fixture-only protection seed; dashboard router unavailable", True)
        else:
            raise AssertionError("unexpected exam catalog response")
        a = self.attempt("/exam/progress")
        answer, nonce, verified = self.state(a)
        self.check("new exam allows ten-second confirmation", self.decision(a, answer, nonce) == "confirm_then_leave")
        fields, signed = self.sign("ticket", aid=a["aid"])
        ticket_body = {"device_id": self.device, "ts": fields["ts"], "locked": False, "signature": signed["signature"]}
        status, _, _ = self.request(f"/api/device/attempts/{a['aid']}/ticket", ticket_body, self.auth(a))
        self.check("ticket refused before lock acknowledgement", status in {400, 403, 422})
        fields, signed = self.sign("ticket", aid=a["aid"])
        ticket_body.update(ts=fields["ts"], locked=True, signature=signed["signature"])
        status, ticket, _ = self.request(f"/api/device/attempts/{a['aid']}/ticket", ticket_body, self.auth(a))
        self.check("locked ticket stays on exam origin", status == 200 and ticket["ticket_url"].startswith(self.origin + "/"))
        ticket_value = urllib.parse.parse_qs(urllib.parse.urlsplit(ticket["ticket_url"]).query)["fp_ticket"][0]
        ref = b64(hashlib.sha256(a["exam"].encode()).digest())[:22]
        status, redeemed = self.site_call("redeem", {"ticket": ticket_value, "exam": ref})
        self.check("site redeems signed locked ticket", status == 200)
        session = {"session": redeemed["session"], "exam": ref}
        self.check("progress accepted", self.site_call("progress", session)[0] == 200)
        answer, nonce, verified = self.state(a)
        self.check("progress refuses Exit", verified["state"] == "progress" and self.decision(a, answer, nonce) == "refuse")
        self.check("before-answering leave conflicts after progress", self.leave(a, "before_answering")[0] == 409)
        submission = {**session, "source": "kit", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()}
        self.check("hand-in accepted", self.site_call("submitted", submission)[0] == 200)
        answer, nonce, verified = self.state(a)
        self.check("signed hand-in allows release", verified["state"] == "submitted" and self.decision(a, answer, nonce) == "unlock")
        altered = {**answer, "state": "started"}
        self.rust("verify-connect-state", expect=False, aid=a["aid"], nonce=nonce, response=altered, key=self.key)
        self.rust("verify-connect-state", expect=False, aid=a["aid"], nonce=secrets.token_hex(16), response=answer, key=self.key)
        self.check("tamper and nonce replay refused", True)
        b = self.attempt("/exam/early")
        status, answer, nonce = self.leave(b, "before_answering")
        self.check("signed leave before answering allows release", status == 200 and self.decision(b, answer, nonce) == "unlock")
        c = self.attempt("/exam/offline")
        answer, nonce, _ = self.state(c)
        self.check("offline rule waits exactly sixty seconds", self.decision(c, answer, nonce, 59_999) == "confirm_then_leave" and self.decision(c, answer, nonce, 60_000) == "leave_offline")
        pending = {"attempt_id": c["aid"], "attempt_token": c["token"], "reason": "offline", "at": int(time.time())}
        path = self.folder / "pending-simulation.json"
        with path.open("x") as file:
            json.dump(pending, file)
            file.flush()
            os.fsync(file.fileno())
        restored = json.loads(path.read_text())
        status, answer, nonce = self.leave({"aid": restored["attempt_id"], "token": restored["attempt_token"]}, restored["reason"])
        self.check("freshly signed offline record delivery acknowledged", status == 200 and answer["reason"] == "left_offline")
        path.unlink()
        resumed = self.attempt(c["exam"])
        self.check("offline leave creates a new reentry attempt", resumed["aid"] != c["aid"] and resumed["initial"].get("reentry") is True)
        with sqlite3.connect(self.folder / "test.db") as db:
            db.execute("UPDATE connect_device_attempts SET deadline_at = datetime('now', '-1 minute') WHERE id = ?", (resumed["aid"],))
        answer, nonce, verified = self.state(resumed)
        self.check("server deadline produces signed time-limit release", verified["state"] == "ended" and answer["reason"] == "time_limit" and self.decision(resumed, answer, nonce) == "unlock")
        status, update, _ = self.request("/api/app/update?platform=windows&version=0.8.8")
        parsed = self.rust("inspect-update", server=self.base, current="0.8.8", response=update)
        self.check("real update contract and minimum gate", status == 200 and parsed["mandatory"] and parsed["latest"] == "0.9.0" and parsed["setup_sha256"] == "ab" * 32)
        self.lifecycle()
        if switch_exam is not None:
            self.exam_switch(teacher, switch_exam)
        return self.results


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--harness", type=Path, default=ROOT / "target" / "debug" / "fp-harness")
    args = parser.parse_args()
    if shutil.disk_usage(ROOT).free < 2 * 1024 ** 3:
        raise SystemExit("fewer than 2 GiB free; local E2E stopped")
    out = ROOT / "out"
    out.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="server-e2e-", dir=out))
    report = {"scope": "Rust protocol/policy with local real server; no native lockdown, browser or durable Rust store", "results": {}}
    try:
        for scheme in ("http", "https"):
            fixture = Fixture(args.source.resolve(), args.harness.resolve(), folder / scheme, scheme)
            try:
                report["results"][scheme] = fixture.run()
            finally:
                fixture.stop()
    finally:
        (folder / "report.json").write_text(json.dumps(report, indent=2))
        print(f"Evidence: {folder}", flush=True)


if __name__ == "__main__":
    main()
