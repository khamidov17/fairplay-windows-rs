"""End-to-end exam flows against a real, unmodified FairPlay server, decided by the real Rust logic crates.

`FlowFixture` extends the connect fixture of `tools/server-e2e.py` (its own flows run first), then drives:

* DKU OJ native lock, progress, release poll and exit code (`flow-driver`, the real `fp_core::native_*` and `fp_session`),
* Connect v2 per-exam switch through the coordinator (`connect-driver`): off, on, ended, deadline, restart replay,
* the generic external exam quit sheet and gentle leave (`flow-driver`, `fp_session::generic_flow`),
* the update check and staging (`flow-driver`, `fp_update`), and the pinned certificate decision over HTTPS.

Only Win32 effects are faked. The HTTP(S) transport is this Python process, which verifies the server certificate against
the generated test CA; the Rust side never sees a socket.
"""
import base64
import hashlib
import importlib.util
import io
import json
import os
import queue
import secrets
import socket
import sqlite3
import ssl
import time
import urllib.parse
import uuid
import zipfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

import e2e_fake_oj as fake

TOOLS = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("fairplay_server_e2e", TOOLS / "server-e2e.py")
shared = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(shared)

UPDATE_VERSION = "0.9.0"
PACKAGE_NAME = f"FairPlay.Exam-{UPDATE_VERSION}-full.nupkg"
HASH_TEXT = "download does not match its SHA-256"


def build_nupkg(version):
    """A Velopack-layout package the Rust extractor accepts (deterministic bytes)."""
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as z:
        def add(name, data):
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data)
        add("FairPlay.Exam.nuspec", f'<?xml version="1.0"?><package><metadata><id>FairPlay.Exam</id><version>{version}</version></metadata></package>')
        add("[Content_Types].xml", "<Types/>")
        add("lib/app/FairPlay.Shell.exe", b"MZ e2e shell " + version.encode())
        add("lib/app/FairPlay.Watchdog.exe", b"MZ e2e watchdog")
        add("lib/app/app-assets/manifest.json", b"{}")
    return buffer.getvalue()


def write_feed(folder, version, sha256, size):
    feed = {"Assets": [{"PackageId": "FairPlay.Exam", "Version": version, "Type": "Full",
                        "FileName": f"FairPlay.Exam-{version}-full.nupkg", "SHA256": sha256, "Size": size}]}
    (folder / "releases.win.json").write_text(json.dumps(feed))


def build_app_files(folder):
    """FAIRPLAY_APP_FILES_DIR content served by the real server at /app/windows/. Returns the package SHA-256."""
    windows = folder / "windows"
    windows.mkdir(parents=True)
    package = build_nupkg(UPDATE_VERSION)
    (windows / PACKAGE_NAME).write_bytes(package)
    sha = hashlib.sha256(package).hexdigest()
    write_feed(windows, UPDATE_VERSION, sha, len(package))
    return sha, package


class FlowDriver(shared.Driver):
    """The shared JSON-lines driver, plus answers to the `need` lines a blocking update command writes while it runs."""
    responder = None

    def call(self, command, expected_error=None, **fields):
        self.process.stdin.write(json.dumps({"command": command, **fields}) + "\n")
        self.process.stdin.flush()
        while True:
            try:
                line = self.answers.get(timeout=30)
            except queue.Empty:
                raise RuntimeError("flow driver timed out") from None
            if line is None:
                raise RuntimeError("flow driver exited or exceeded response bound")
            answer = json.loads(line)
            if "need" in answer:
                self.process.stdin.write(json.dumps(self.responder(answer)) + "\n")
                self.process.stdin.flush()
                continue
            if answer.get("error") != expected_error:
                raise AssertionError(f"flow {command}: {answer.get('error', 'missing expected error')} (wanted {expected_error})")
            return answer


def b64(data):
    return base64.b64encode(data).decode()


class FlowFixture(shared.Fixture):
    def __init__(self, source, harness, folder, scheme, oj, keys, app_files, package_sha):
        self.oj, self.keys, self.package_sha = oj, keys, package_sha
        env = {
            "DKUOJ_URL": oj.url, "DKUOJ_TOKEN": fake.TOKEN, "DKUOJ_INSTALLATION_ID": fake.INSTALLATION,
            "DKUOJ_CONFIRM_EXISTING_INSTALLATION_ID": fake.INSTALLATION,
            "FAIRPLAY_NATIVE_EXIT_PRIVATE_KEY": b64(keys["exit_private"]),
            "FAIRPLAY_NATIVE_LOCK_SIGNING_KEY": b64(keys["signing_seed"]),
            "FAIRPLAY_APP_FILES_DIR": str(app_files),
            "FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS": json.dumps({PACKAGE_NAME: package_sha}),
        }
        super().__init__(source, harness, folder, scheme, env_extra=env)
        self.flow_bin = harness.with_name("flow-driver" + harness.suffix)
        self.connect_bin = harness.with_name("connect-driver" + harness.suffix)
        self.app_files = app_files
        self.drivers = []

    def stop(self):
        for driver in self.drivers:
            try:
                driver.stop()
            except Exception:
                pass
        super().stop()

    # ------------------------------------------------------------------ helpers
    def flow_driver(self):
        driver = FlowDriver(self.flow_bin)
        driver.responder = self.respond
        self.drivers.append(driver)
        return driver

    def connect_driver(self, device=None):
        driver = shared.Driver(self.connect_bin)
        self.drivers.append(driver)
        driver.call("init", device_id=device or self.device + "-" + secrets.token_hex(4), key=self.key)
        return driver

    def respond(self, need):
        """Carry one Rust update-check request to the real server (the Rust side has no socket)."""
        if need["need"] == "api":
            headers = {"If-None-Match": need["if_none_match"]} if need.get("if_none_match") else {}
            try:
                status, body, answer_headers = self.request("/" + need["path"], headers=headers, raw=True)
            except OSError:
                return None
            return {"status": status, "body": b64(body), "etag": answer_headers.get("ETag")}
        parts = urllib.parse.urlsplit(need["url"])
        if f"{parts.scheme}://{parts.netloc}" != self.base:
            return {"refused": True}
        headers = {"Range": f"bytes={need['start']}-"} if need["start"] else {}
        status, body, answer_headers = self.request(parts.path + (f"?{parts.query}" if parts.query else ""), headers=headers, raw=True)
        self.update_fetches.append(parts.path)
        if self.tamper and parts.path.endswith(".nupkg") and body:
            body = bytes([body[0] ^ 1]) + body[1:]
        return {"status": status, "body": b64(body)}

    def teacher_headers(self):
        status, login, _ = self.request("/api/auth/login", {"username": "owner", "password": self.password})
        assert status == 200
        return {"Authorization": "Bearer " + login["token"]}

    def discover(self, key, protected=True, **patch):
        """Let the connector report an exam page, then set the teacher's per-exam switch through the real API."""
        assert self.site_call("ping", {"version": "2.0.0", "exam_keys": [key]})[0] == 200
        teacher = self.teacher_headers()
        status, catalog, _ = self.request("/api/connect/exams", headers=teacher)
        exam = next(e for e in catalog["exams"] if e["site_origin"] == self.origin and e["key"] == key)
        if protected or patch:
            status, updated, _ = self.request(f"/api/connect/exams/{exam['id']}", {"protected": protected, **patch}, teacher, method="PATCH")
            self.check(f"teacher sets {key} protection {'on' if protected else 'off'} through the real API", status == 200 and updated["protected"] is protected)
        return exam

    def real(self, request):
        """Send one Rust-built coordinator request to the real server."""
        headers = {"X-FairPlay-Device": request["device_id"]}
        if request["bearer"]:
            headers["Authorization"] = "Bearer " + request["bearer"]
        if request["beat"]:
            headers["X-FairPlay-Beat"] = request["beat"]
        return self.request("/" + request["path"], request["body"], headers)

    def sql(self, query, args=()):
        with sqlite3.connect(self.folder / "test.db") as db:
            return db.execute(query, args).fetchall()

    # ------------------------------------------------------------------ run
    def run(self):
        super().run()
        self.update_fetches, self.tamper = [], False
        self.connect_switch()
        self.site_declared_exam()
        self.native_exit_flows()
        self.native_release_flows()
        self.generic_flows()
        self.update_flows()
        self.tls_pins()
        return self.results

    # ------------------------------------------------------------------ 3. Connect v2 per-exam switch (real coordinator)
    def site_declared_exam(self):
        key, page = "/site-exam/e2e_student", "/student/participation"
        start, end = int(time.time()) - 60, int(time.time()) + 600
        def challenge(until):
            doc = {"k": self.kid, "e": key, "n": shared.b64(secrets.token_bytes(16)), "t": int(time.time()), "o": self.origin, "p": page, "s": 1, "b": start, "u": until}
            payload = shared.b64(json.dumps(doc, separators=(",", ":")).encode())
            return "fpx1." + payload + "." + shared.mac(shared.derive(self.secret, b"fairplay-connect v2 exam challenge"), "v2-challenge\n" + payload)
        times = {"key": key, "starts_at": datetime.fromtimestamp(start, timezone.utc).isoformat(), "ends_at": datetime.fromtimestamp(end, timezone.utc).isoformat(), "source": "site", "allow": ["docs.python.org", "duke.box.com"]}
        self.check("site ping accepts per-exam allowed websites", self.site_call("ping", {"times": [times]})[0] == 200)
        driver = self.connect_driver()
        request = driver.call("create", page=self.origin + page, challenge=challenge(end), wall_ms=self.ts(), now_ms=0)["request"]
        status, created, _ = self.real(request)
        self.check("site-declared challenge creates an attempt without a teacher switch", status == 201)
        self.check("site-declared attempt uses the student's own signed end", created["deadline"] == end)
        self.check("site-declared signed attempt includes the website's allowed hosts", {"docs.python.org", "duke.box.com"}.issubset(created["allowed"]))
        driver.call("reply", id=request["id"], status=status, body=created, now_ms=0, wall_seconds=int(time.time()))
        driver.call("lock", now_ms=0)
        request = driver.call("ticket", wall_ms=self.ts(), now_ms=0)["request"]
        status, ticket, _ = self.real(request)
        url = driver.call("reply", id=request["id"], status=status, body=ticket, now_ms=0, wall_seconds=int(time.time()))["load"]
        self.check("site-declared ticket returns to the requested page rather than synthetic exam key", urllib.parse.urlsplit(url).path == page)
        value = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["fp_ticket"][0]
        ref = shared.b64(hashlib.sha256(key.encode()).digest())[:22]
        status, redeemed = self.site_call("redeem", {"ticket": value, "exam": ref})
        self.check("site-declared ticket redeems for the synthetic exam reference", status == 200)
        self.check("named site-declared redemption preserves its original response shape", redeemed["exam"] == ref and "site_key" not in redeemed and "site_end" not in redeemed)
        driver.call("reopen")
        request = driver.call("ticket", wall_ms=self.ts(), now_ms=1)["request"]
        status, ticket, _ = self.real(request)
        url = driver.call("reply", id=request["id"], status=status, body=ticket, now_ms=1, wall_seconds=int(time.time()))["load"]
        value = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["fp_ticket"][0]
        wrong_ref = shared.b64(hashlib.sha256(b"/site-exam/another_student").digest())[:22]
        status, refused = self.site_call("redeem", {"ticket": value, "exam": wrong_ref})
        self.check("wrong explicit site-declared exam reference is refused without revealing ticket data", status == 404 and "session" not in refused and "site_key" not in refused)
        status, foreign, _ = self.request("/api/dev/sites", {"origin": f"{self.scheme}://other-exam.example.test"}, self.teacher_headers())
        self.check("foreign connector fixture registered", status == 201)
        foreign_key = json.loads(shared.unb64(foreign["connect_key"].split(".", 1)[1]))
        original_key = self.kid, self.secret
        try:
            self.kid, self.secret = foreign_key["k"], shared.unb64(foreign_key["s"])
            self.check("foreign connector fixture authenticated", self.site_call("ping", {"mode": "report", "version": "2.0.0"})[0] == 200 and self.site_call("test", {"version": "2.0.0"})[0] == 200)
            status, refused = self.site_call("redeem", {"ticket": value})
            self.check("omitted exam cannot redeem another site's ticket", status == 404 and "session" not in refused and "site_key" not in refused)
        finally:
            self.kid, self.secret = original_key
        status, redeemed = self.site_call("redeem", {"ticket": value})
        self.check("site-declared ticket redeems without exam after wrong-exam and foreign-site refusals", status == 200 and redeemed["exam"] == ref and redeemed["site_key"] == "e2e_student")
        self.check("omitted-exam redemption returns the site's original declared end", datetime.fromisoformat(redeemed["site_end"].replace("Z", "+00:00")).timestamp() == end)
        status, replay = self.site_call("redeem", {"ticket": value})
        self.check("omitted-exam redemption remains single-use", status == 409 and "session" not in replay)
        session = {"session": redeemed["session"], "exam": redeemed["exam"]}
        self.check("site-declared exam progress is recorded", self.site_call("progress", session)[0] == 200)
        later = end + 1800
        status, extension = self.site_call("extend", {**session, "end": datetime.fromtimestamp(later, timezone.utc).isoformat()})
        self.check("site extra time extends an open attempt", status == 200 and extension["extended"])
        self.check("site ping replaces the exam allowed list", self.site_call("ping", {"times": [{**times, "allow": ["reference.example.org"]}]})[0] == 200)
        request = driver.call("poll", wall_ms=self.ts(), now_ms=6000)["request"]
        status, state, _ = self.real(request)
        self.check("fresh signed state replaces revoked allowed hosts", "reference.example.org" in state["allowed"] and "docs.python.org" not in state["allowed"] and "duke.box.com" not in state["allowed"])
        result = driver.call("reply", id=request["id"], status=status, body=state, now_ms=6000, wall_seconds=int(time.time()))
        self.check("Rust consumes the signed extended deadline and retains the progressed lock", state["deadline"] == later and state["state"] == "progress" and not result.get("release") and driver.call("inspect", now_ms=6000)["phase"] == "Locked")
        status, shorter = self.site_call("extend", {**session, "end": datetime.fromtimestamp(end, timezone.utc).isoformat()})
        self.check("a shorter site extension never shortens the existing deadline", status == 200 and not shorter["extended"] and shorter["deadline"] == extension["deadline"])
        status, capped = self.site_call("extend", {**session, "end": datetime.fromtimestamp(start + 7 * 86400, timezone.utc).isoformat()})
        started_at, stored_deadline = self.sql("SELECT started_at, deadline_at FROM connect_device_attempts WHERE id = ?", (created["attempt_id"],))[0]
        started_at = datetime.fromisoformat(started_at).replace(tzinfo=timezone.utc)
        stored_deadline = datetime.fromisoformat(stored_deadline).replace(tzinfo=timezone.utc)
        capped_deadline = datetime.fromisoformat(capped["deadline"].replace("Z", "+00:00"))
        wire_deadline = stored_deadline.replace(microsecond=(stored_deadline.microsecond // 1000) * 1000)
        self.check("site extra time is exactly capped at twenty-four hours from persisted attempt start", status == 200 and capped["extended"] and stored_deadline == started_at + timedelta(hours=24) and capped_deadline == wire_deadline)
        teacher = self.teacher_headers()
        status, catalog, _ = self.request("/api/connect/exams", headers=teacher)
        exam = next(exam for exam in catalog["exams"] if exam["site_origin"] == self.origin and exam["key"] == key)
        status, _, _ = self.request(f"/api/connect/exams/{exam['id']}", {"protected": False}, teacher, method="PATCH")
        self.check("teacher API refuses overriding a site-declared exam", status == 409)
        status, _ = self.site_call("submitted", {**session, "source": "site", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()})
        self.check("the site's authoritative hand-in is accepted", status == 200)
        request = driver.call("poll", wall_ms=self.ts(), now_ms=12000)["request"]
        status, state, _ = self.real(request)
        result = driver.call("reply", id=request["id"], status=status, body=state, now_ms=12000, wall_seconds=int(time.time()))
        self.check("signed site hand-in releases the same attempt", status == 200 and state["state"] == "submitted" and result.get("release", {}).get("attempt_id") == created["attempt_id"])
        driver.call("released")
        status, ended = self.site_call("extend", {**session, "end": datetime.fromtimestamp(start + 14 * 86400, timezone.utc).isoformat()})
        ended_state, ended_deadline = self.sql("SELECT state, deadline_at FROM connect_device_attempts WHERE id = ?", (created["attempt_id"],))[0]
        self.check("extra time never reopens a submitted attempt or changes its persisted deadline", status == 200 and not ended["extended"] and ended["deadline"] == capped["deadline"] and ended_state == "submitted" and datetime.fromisoformat(ended_deadline).replace(tzinfo=timezone.utc) == stored_deadline)
        request = driver.call("create", page=self.origin + page, challenge=challenge(later), wall_ms=self.ts(), now_ms=13000)["request"]
        status, reopened, _ = self.real(request)
        self.check("site reopening creates a distinct reentry attempt", status == 201 and reopened["reentry"] and reopened["attempt_id"] != created["attempt_id"])
        driver.call("reply", id=request["id"], status=status, body=reopened, now_ms=13000, wall_seconds=int(time.time()))
        expired = self.connect_driver()
        request = expired.call("create", page=self.origin + page, challenge=challenge(int(time.time()) - 1), wall_ms=self.ts(), now_ms=0)["request"]
        status, refusal, _ = self.real(request)
        self.check("an expired personal site window refuses before lock", status == 409 and refusal.get("code") == "exam_ended")
        expired.call("reply", expected_error="InvalidReply", id=request["id"], status=status, body=refusal, now_ms=0, wall_seconds=int(time.time()))
        self.check("expired site challenge leaves the Rust coordinator idle", expired.call("inspect", now_ms=0)["phase"] == "Idle")

    def connect_switch(self):
        # exam that is off: the server refuses creation with exam_off, the coordinator never reaches a lock
        self.discover("/e2e/off", protected=False)
        driver = self.connect_driver()
        request = driver.call("create", page=self.origin + "/e2e/off", challenge=self.challenge("/e2e/off"), wall_ms=self.ts(), now_ms=0)["request"]
        status, body, _ = self.real(request)
        self.check("real server answers exam_off for an exam the teacher left off", status == 409 and body.get("code") == "exam_off")
        driver.call("reply", expected_error="InvalidReply", id=request["id"], status=status, body=body, now_ms=0, wall_seconds=int(time.time()))
        self.check("exam_off leaves the coordinator without an attempt and without a lock", driver.call("inspect", now_ms=0)["phase"] == "Idle")
        driver.call("ticket", expected_error="NotLocked", wall_ms=self.ts(), now_ms=0)
        driver.call("lock", expected_error="Stale", now_ms=0)

        # exam that is on, then ended by the teacher's end time
        self.discover("/e2e/ended", protected=True, ends_at=(datetime.now(timezone.utc) - timedelta(minutes=2)).isoformat())
        ended = self.connect_driver()
        request = ended.call("create", page=self.origin + "/e2e/ended", challenge=self.challenge("/e2e/ended"), wall_ms=self.ts(), now_ms=0)["request"]
        status, body, _ = self.real(request)
        self.check("real server answers exam_ended past the teacher's end", status == 409 and body.get("code") == "exam_ended")
        ended.call("reply", expected_error="InvalidReply", id=request["id"], status=status, body=body, now_ms=0, wall_seconds=int(time.time()))
        self.check("exam_ended creates no attempt and takes no lock", ended.call("inspect", now_ms=0)["phase"] == "Idle")

        # deadline unlocks: the signed time-limit answer releases a progressed attempt
        self.discover("/e2e/deadline", protected=True)
        driver = self.connect_driver()
        now = 0
        request = driver.call("create", page=self.origin + "/e2e/deadline", challenge=self.challenge("/e2e/deadline"), wall_ms=self.ts(), now_ms=now)["request"]
        status, created, _ = self.real(request)
        driver.call("reply", id=request["id"], status=status, body=created, now_ms=now, wall_seconds=int(time.time()))
        driver.call("lock", now_ms=now)
        request = driver.call("ticket", wall_ms=self.ts(), now_ms=now)["request"]
        status, ticket, _ = self.real(request)
        url = driver.call("reply", id=request["id"], status=status, body=ticket, now_ms=now, wall_seconds=int(time.time()))["load"]
        value = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["fp_ticket"][0]
        ref = shared.b64(hashlib.sha256(b"/e2e/deadline").digest())[:22]
        status, refused = self.site_call("redeem", {"ticket": value})
        self.check("teacher-defined exam refuses omitted-exam redemption without consuming its ticket", status == 404 and "session" not in refused and "site_key" not in refused)
        status, redeemed = self.site_call("redeem", {"ticket": value, "exam": ref})
        self.check("coordinator ticket is redeemed by the exam site", status == 200)
        self.site_call("progress", {"session": redeemed["session"], "exam": ref})
        self.sql("UPDATE connect_device_attempts SET deadline_at = datetime('now', '-1 minute') WHERE id = ?", (created["attempt_id"],))
        now += 6000
        request = driver.call("poll", wall_ms=self.ts(), now_ms=now)["request"]
        status, state, _ = self.real(request)
        result = driver.call("reply", id=request["id"], status=status, body=state, now_ms=now, wall_seconds=int(time.time()))
        self.check("signed time limit unlocks even with answers saved", state.get("state") == "ended" and state.get("reason") == "time_limit"
                   and result["release"] and result["release"]["attempt_id"] == created["attempt_id"])
        driver.call("released")
        self.check("native lock released only after the deadline release is acknowledged", driver.call("inspect", now_ms=now)["phase"] == "Idle")

        # offline leave saved, then replayed after the app restarts
        self.discover("/e2e/restart", protected=True)
        device = self.device + "-restart"
        first = self.connect_driver(device)
        now = 0
        request = first.call("create", page=self.origin + "/e2e/restart", challenge=self.challenge("/e2e/restart"), wall_ms=self.ts(), now_ms=now)["request"]
        status, created, _ = self.real(request)
        first.call("reply", id=request["id"], status=status, body=created, now_ms=now, wall_seconds=int(time.time()))
        first.call("lock", now_ms=now)
        self.check("offline Exit waits the full sixty seconds", first.call("inspect", now_ms=59_999)["decision"]["kind"] == "confirm"
                   and first.call("inspect", now_ms=60_000)["decision"]["kind"] == "offline")
        first.call("confirm", now_ms=60_000)
        request = first.call("leave", wall_ms=self.ts(), now_ms=70_000)["request"]
        result = first.call("reply", id=request["id"], status=None, now_ms=78_000, wall_seconds=int(time.time()))
        self.check("offline leave is released only after it is saved", result["release"]["reason"] == "LeftOffline" and first.call("inspect", now_ms=78_000)["pending_count"] == 1)
        first.call("released")
        saved = first.call("export-pending")["pending"]
        path = self.folder / "pending-restart.json"
        with path.open("x") as file:
            json.dump(saved, file)
            file.flush()
            os.fsync(file.fileno())
        first.stop()
        restarted = shared.Driver(self.connect_bin)
        self.drivers.append(restarted)
        restarted.call("init", device_id=device, key=self.key, pending=json.loads(path.read_text()))
        self.check("restarted app reloads the saved offline leave", restarted.call("inspect", now_ms=0)["pending_count"] == 1)
        restarted.call("create", expected_error="PendingLeaves", page=self.origin + "/e2e/restart", challenge=self.challenge("/e2e/restart"), wall_ms=self.ts(), now_ms=0)
        request = restarted.call("pending", wall_ms=self.ts(), now_ms=0)["request"]
        status, answer, _ = self.real(request)
        restarted.call("reply", id=request["id"], status=status, body=answer, now_ms=0, wall_seconds=int(time.time()))
        self.check("real server accepts the replayed offline leave and the store empties", status == 200 and restarted.call("inspect", now_ms=0)["pending_count"] == 0)
        request = restarted.call("create", page=self.origin + "/e2e/restart", challenge=self.challenge("/e2e/restart"), wall_ms=self.ts(), now_ms=1000)["request"]
        status, created, _ = self.real(request)
        restarted.call("reply", id=request["id"], status=status, body=created, now_ms=1000, wall_seconds=int(time.time()))
        self.check("exam can be re-entered after the replay (reentry attempt)", created.get("reentry") is True)

    # ------------------------------------------------------------------ 1. DKU OJ native
    def bridge(self, method, path, body=None, acting=fake.TEACHER):
        data = json.dumps(body).encode() if body is not None else b""
        path += ("&" if "?" in path else "?") + "installation_id=" + fake.INSTALLATION
        return self.request(path, data if body is not None else None, fake.sign_oj_to_fp(method, path, data, acting), method=method)

    def native_setup(self):
        v1 = "/api/integrations/dkuoj/v1"
        if not getattr(self, "oj_synced", False):
            self.check("real server accepts the signed DKU OJ sync call", self.bridge("POST", v1 + "/sync", {"exam_key": fake.EXAM_KEY})[0] == 200)
            end = time.time() + 30
            while time.time() < end and self.bridge("GET", v1 + "/exams/" + fake.EXAM_KEY)[0] != 200:
                time.sleep(0.5)
            status, view, _ = self.bridge("GET", v1 + "/exams/" + fake.EXAM_KEY)
            self.check("real server synced the DKU OJ exam and its editor from the signed listing", status == 200 and view["synced"])
            self.oj_synced = True
        self.oj_key = getattr(self, "oj_key", None) or fake.oj_signing_key()
        driver = self.flow_driver()
        self.native_device = hashlib.sha256(secrets.token_bytes(8)).hexdigest()
        init = driver.call("native-init", device_id=self.native_device, app_key=self.key, signing_public=b64(self.keys["signing_public"]),
                           oj_public=fake.public_b64(self.oj_key), now_ms=int(time.time() * 1000))
        request = driver.call("native-register")["request"]
        status, answer, _ = self.request(request["path"], request["body"])
        self.check("real server registers the native lock with a signed verifier", status == 201 and answer["verifier_iterations"] == 600_000)
        # a verifier the real server did not sign is refused
        forged = dict(answer, verifier_hash=b64(hashlib.sha256(b"forged").digest()))
        driver.call("native-registered", expected_error="UntrustedVerifier", status=201, body=forged, boot="boot-1")
        driver.call("native-registered", status=status, body=answer, boot="boot-1")
        return driver, init["lock_id"], init["display"]

    def oj_context(self, driver, lock, session, state, *, user=fake.STUDENT, **kw):
        now = int(time.time())
        claim = driver.call("native-claim", contest=fake.EXAM_KEY)
        envelope = fake.native_context(self.oj_key, nonce=claim["nonce"], device=self.native_device, session=session, user=user,
                                       contest=fake.EXAM_KEY, state=state, now=now, lock=lock, **kw)
        return envelope, now

    def native_exit_flows(self):
        driver, lock, display = self.native_setup()
        session = str(uuid.uuid4())
        envelope, now = self.oj_context(driver, lock, session, "active", deadline=int(time.time()) + 5400)
        accepted = driver.call("native-accept", envelope=envelope, now_s=now)
        self.check("signed OJ context starts the native exam and binds the lock", accepted["action"] == "RetainLock" and accepted["lock"] == lock and accepted["release"] == "None")
        status, answer, _ = self.bridge("POST", f"/api/integrations/dkuoj/v1/exams/{fake.EXAM_KEY}/students/{fake.STUDENT}/native-exit",
                                        {"mac_code": display, "reason": "e2e lost the laptop lid"})
        self.check("DKU OJ asks the real server for the native exit code of this lock", status == 200 and len(answer["code"]) == 6)
        code = answer["code"]
        wrong = "000000" if code != "000000" else "111111"
        base_ms, mono = int(time.time() * 1000), 1000.0
        results = []
        for i in range(5):
            results.append(driver.call("native-attempt", code=wrong, now_ms=base_ms + i * 1000, mono_s=mono + i, boot="boot-1", now_s=now))
        self.check("four wrong native codes count down, the fifth starts the cooldown", [r["result"] for r in results] == ["Wrong"] * 4 + ["Wait"]
                   and [r.get("remaining") for r in results[:4]] == [4, 3, 2, 1])
        until = results[4]["until_ms"]
        during = driver.call("native-attempt", code=code, now_ms=base_ms + 60_000, mono_s=mono + 60, boot="boot-1", now_s=now)
        self.check("the right code is refused during the five minute cooldown", during["result"] == "Wait" and during["until_ms"] == until)
        reboot = driver.call("native-attempt", code=code, now_ms=base_ms + 120_000, mono_s=5.0, boot="boot-2", now_s=now)
        self.check("a reboot never shortens the cooldown", reboot["result"] == "Wait" and reboot["until_ms"] >= until)
        until = reboot["until_ms"]
        after = driver.call("native-attempt", code=code, now_ms=until + 1000, mono_s=5.0 + 400, boot="boot-2", now_s=now)
        self.check("the real exit code is accepted after the cooldown", after["result"] == "Accepted")
        state = driver.call("native-state")
        self.check("accepting the code clears the counters", state["wrong"] == 0 and state["until_ms"] is None and state["bound"])
        short = driver.call("native-attempt", code="12345", now_ms=until + 5000, mono_s=mono + 400, boot="boot-1", now_s=now)
        self.check("a malformed code never counts", short["result"] == "Malformed")

        # a code from another lock is not this lock's code
        other, other_lock, other_display = self.native_setup()
        status, answer, _ = self.bridge("POST", f"/api/integrations/dkuoj/v1/exams/{fake.EXAM_KEY}/students/{fake.STUDENT}/native-exit",
                                        {"mac_code": other_display, "reason": "e2e second lock"})
        self.check("every lock has its own code", status == 200 and answer["code"] != code)
        status, _, _ = self.bridge("POST", f"/api/integrations/dkuoj/v1/exams/{fake.EXAM_KEY}/students/bob/native-exit",
                                   {"mac_code": display, "reason": "another student"})
        self.check("the real server refuses a code for a lock another student already used", status == 409)

    def native_release_flows(self):
        driver, lock, display = self.native_setup()
        session = str(uuid.uuid4())
        envelope, now = self.oj_context(driver, lock, session, "active", deadline=int(time.time()) + 5400)
        driver.call("native-accept", envelope=envelope, now_s=now, joining=True)
        self.check("first poll is the renew", driver.call("native-poll", now_s=100.0)["kind"] == "Renew")
        envelope, now = self.oj_context(driver, lock, session, "active", deadline=int(time.time()) + 5400)
        self.check("progress renew keeps the lock", driver.call("native-accept", envelope=envelope, now_s=now)["action"] == "RetainLock")
        driver.call("native-poll", now_s=100.0, renewed=True)
        self.check("state polls follow between renews", driver.call("native-poll", now_s=105.0)["kind"] == "State")
        # forged and replayed answers cannot release
        envelope, now = self.oj_context(driver, lock, session, "released")
        forged = fake.native_context(fake.oj_signing_key(), nonce=json.loads(base64.b64decode(json.loads(envelope)["payload"]))["nonce"],
                                     device=self.native_device, session=session, user=fake.STUDENT, contest=fake.EXAM_KEY, state="released", now=now, lock=lock)
        driver.call("native-accept", expected_error="InvalidSignature", envelope=forged, now_s=now)
        driver.call("native-accept", expected_error="WrongNonce", envelope=fake.native_context(self.oj_key, nonce=str(uuid.uuid4()), device=self.native_device,
                    session=session, user=fake.STUDENT, contest=fake.EXAM_KEY, state="released", now=now, lock=lock), now_s=now)
        other_session = fake.native_context(self.oj_key, nonce=json.loads(base64.b64decode(json.loads(envelope)["payload"]))["nonce"], device=self.native_device,
                                            session=str(uuid.uuid4()), user=fake.STUDENT, contest=fake.EXAM_KEY, state="released", now=now, lock=lock)
        self.check("forged, replayed and foreign-session answers cannot release", driver.call("native-accept", expected_error="BindingMismatch", envelope=other_session, now_s=now) is not None)
        envelope, now = self.oj_context(driver, lock, session, "released")
        released = driver.call("native-accept", envelope=envelope, now_s=now)
        self.check("the signed released answer releases to the first screen", released["action"] == "ReleaseToFirstScreen" and released["release"] == "ReleaseToFirstScreen")

    # ------------------------------------------------------------------ 4. generic external exam
    def generic_flows(self):
        status, answer, _ = self.request("/api/public/site-status", {"origin": self.origin})
        self.check("real server reports the registered exam site as connected", status == 200 and answer == {"state": "connected"})
        status, unknown, _ = self.request("/api/public/site-status", {"origin": f"{self.scheme}://unregistered.example.test"})
        self.check("real server reports an unknown site as not connected", status == 200 and unknown == {"state": "not_connected"})
        marker = self.folder / "leave-marker.json"
        driver = self.flow_driver()
        site = driver.call("site-state", status=200, body=answer, signed_in=True)["site"]
        opened = driver.call("generic-open", body={"kind": "generic", "exam_type": "supervised", "site_state": site}, from_first_screen=False,
                             attempt_id="da_e2e_generic_1", hosts=["exam.example.test"], marker=str(marker))
        self.check("a connected supervised exam refuses to quit on its own", opened["quit_action"] == "AskTeacher" and not opened["allows_leaving"])
        quit_fx = driver.call("generic-quit")["effects"]
        sheet = quit_fx[0]
        self.check("the quit sheet offers only keep working and the exit code", sheet["kind"] == "present_sheet" and sheet["choices"] == ["KeepWorking", "EnterExitCode"])
        self.check("a Leave button the sheet never offered does nothing", driver.call("generic-sheet", choice="Leave")["effects"] == [])
        driver.call("generic-quit")
        self.check("the exit code button opens the code entry", driver.call("generic-sheet", choice="EnterExitCode")["effects"][0]["kind"] == "enterexitcode")
        self.check("no marker is written while the student stays", not marker.exists())

        # a real signed hand-in on the real server leaves with the gentle cover
        self.discover("/e2e/generic", protected=True)
        attempt = self.attempt("/e2e/generic")
        fields, signed = self.sign("ticket", aid=attempt["aid"])
        status, ticket, _ = self.request(f"/api/device/attempts/{attempt['aid']}/ticket", {"device_id": self.device, "ts": fields["ts"], "locked": True, "signature": signed["signature"]}, self.auth(attempt))
        ref = shared.b64(hashlib.sha256(b"/e2e/generic").digest())[:22]
        value = urllib.parse.parse_qs(urllib.parse.urlsplit(ticket["ticket_url"]).query)["fp_ticket"][0]
        status, redeemed = self.site_call("redeem", {"ticket": value, "exam": ref})
        session = {"session": redeemed["session"], "exam": ref}
        self.site_call("progress", session)
        # time is up before the hand-in: the flow asks the real server and keeps waiting
        fx = driver.call("generic-deadline")["effects"]
        self.check("deadline of a connected exam shows time up and asks the server about the hand-in", [e["kind"] for e in fx] == ["notice", "start_timer", "check_hand_in"])
        answer_state, nonce, verified = self.state(attempt)
        self.check("no signed hand-in yet: the flow keeps waiting", verified["state"] == "progress" and driver.call("generic-hand-in-checked", confirmed=False)["effects"] == [])
        self.site_call("submitted", {**session, "source": "kit", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()})
        answer_state, nonce, verified = self.state(attempt)
        fx = driver.call("generic-hand-in-checked", confirmed=verified["state"] == "submitted")["effects"]
        kinds = [e["kind"] for e in fx]
        self.check("the signed hand-in starts the gentle leave: cover, then a minute", "show_cover" in kinds and fx[-1]["kind"] == "start_timer" and fx[-1]["seconds"] == 60.0 and marker.exists())
        self.check("the leave marker records this attempt", json.loads(marker.read_text())["attemptId"] == "da_e2e_generic_1")
        fx = driver.call("generic-timer", timer="Gentle")["effects"]
        self.check("after the minute the view closes and its site data is wiped", [e["kind"] for e in fx] == ["close_view", "start_timer", "wipe"] and fx[2]["hosts"] == ["exam.example.test"])
        fx = driver.call("generic-wipe-done")["effects"]
        self.check("the leave ends with the attempt reported as handed in", fx[-1] == {"kind": "leave_completed", "reason": "signed_handin"} and not marker.exists())
        status, answer_state, nonce = self.leave(attempt, "before_answering")
        self.check("a before-answering leave cannot rewrite a handed-in attempt", status == 200 and answer_state["state"] == "submitted")

        # a student who started a practice session by themselves can quit; a crash in the middle is finished at the next start
        self_marker = self.folder / "self-marker.json"
        site = driver.call("site-state", status=200, body=unknown, signed_in=True)["site"]
        self.check("an unknown site maps to the unregistered state", site == "unregistered")
        solo = self.flow_driver()
        opened = solo.call("generic-open", body={"kind": "generic", "self_started": True}, from_first_screen=True, attempt_id="",
                           hosts=["practice.example.test"], marker=str(self_marker))
        self.check("a self-started session may quit after a short wait", opened["quit_action"] == "LeaveAfterWait" and opened["allows_leaving"])
        sheet = solo.call("generic-quit")["effects"][0]
        self.check("its quit sheet asks to leave and waits three seconds", sheet["sheet"] == "LeaveWait" and sheet["choices"] == ["KeepWorking", "Leave"] and sheet["wait_seconds"] == 3)
        fx = solo.call("generic-sheet", choice="Leave")["effects"]
        self.check("leaving starts the gentle cover and writes the marker", "show_cover" in [e["kind"] for e in fx] and self_marker.exists())
        solo.stop()
        self.drivers.remove(solo)
        recovery = self.flow_driver()
        found = recovery.call("generic-recover", marker=str(self_marker))
        self.check("a crashed leave is finished at the next start with no second cover and no minute of waiting",
                   found["recovered"] == "" and [e["kind"] for e in found["effects"]] == ["close_view", "start_timer", "wipe"] and found["effects"][1]["seconds"] == 10.0)
        done = recovery.call("generic-recovered-wipe-done")
        self.check("the recovered leave wipes and removes the marker", done["effects"][-1]["kind"] == "finished" and done["marker_left"] is False and not self_marker.exists())
        gentle = self.flow_driver()
        gentle.call("generic-open", body={"kind": "generic", "self_started": True}, from_first_screen=True, attempt_id="", hosts=["practice.example.test"], marker=str(self_marker))
        gentle.call("generic-quit")
        gentle.call("generic-sheet", choice="Leave")
        gentle.call("generic-timer", timer="Gentle")
        fx = gentle.call("generic-wipe-done")["effects"]
        self.check("a self-started leave ends back on the start page, not as an exam finish", fx[-1]["kind"] == "selfstartedleft")

    # ------------------------------------------------------------------ 5. update check and staging
    def update_flows(self):
        driver = self.flow_driver()
        root = self.folder / "updater"
        root.mkdir()
        status, announced, _ = self.request("/api/app/update?platform=windows&version=0.8.8")
        self.check("server announces the newer Windows version with its feed and package hash",
                   status == 200 and announced["latest_version"] == UPDATE_VERSION and announced["package_sha256"] == {PACKAGE_NAME: self.package_sha})
        before = len(self.update_fetches)
        locked = driver.call("update-check", root=str(root), server=self.base + "/", current="0.8.8", installed=True, locked=True)
        self.check("an exam lock refuses the update check without any request", locked == {"result": "refused", "reason": "locked"} and len(self.update_fetches) == before)
        found = driver.call("update-check", root=str(root), server=self.base + "/", current="0.8.8", installed=True)
        self.check("the check finds the update named by the real server and its feed", found["result"] == "update" and found["found"]["version"] == UPDATE_VERSION
                   and found["found"]["sha256"] == self.package_sha and found["found"]["mandatory"] is True)
        # the transfer is damaged in flight: the hash check refuses it and nothing is staged
        self.tamper = True
        driver.call("update-stage", expected_error=HASH_TEXT, root=str(root), current="0.8.8")
        self.tamper = False
        self.check("a damaged download is refused and leaves nothing staged", not (root / "local" / "FairPlay.Exam" / "staging" / UPDATE_VERSION).exists())
        staged = driver.call("update-stage", root=str(root), current="0.8.8")
        directory = Path(staged["dir"])
        files = {p.relative_to(directory / "app").as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in (directory / "app").rglob("*") if p.is_file()}
        self.check("the verified package is staged with every file hashed", staged["staged"] == UPDATE_VERSION and files == {k: v["sha256"] for k, v in staged["files"].items()}
                   and "FairPlay.Shell.exe" in files and (directory / "manifest.json").is_file())
        self.check("the staged files are the ones the server packaged", files["FairPlay.Shell.exe"] == hashlib.sha256(b"MZ e2e shell " + UPDATE_VERSION.encode()).hexdigest())
        self.check("the package download was removed after staging", not any(p.name.endswith(".nupkg") for p in directory.parent.rglob("*") if p.is_file()))
        # the feed and the server announcement must agree about the package hash
        feed = self.app_files / "windows" / "releases.win.json"
        good = feed.read_text()
        feed.write_text(good.replace(self.package_sha, "0" * 64))
        driver.call("update-check", expected_error=HASH_TEXT, root=str(root), server=self.base + "/", current="0.8.8", installed=True)
        self.check("a feed that disagrees with the server about the package hash is refused", True)
        feed.write_text(good)
        # already up to date, and a not-newer feed
        same = driver.call("update-check", root=str(root), server=self.base + "/", current=UPDATE_VERSION, installed=True)
        self.check("the current version is up to date", same["result"] == "up_to_date")
        feed.write_text(json.dumps({"Assets": []}))
        behind = driver.call("update-check", root=str(root), server=self.base + "/", current="0.8.9", installed=True)
        self.check("a feed with nothing newer is a publishing lag, not an update", behind["result"] == "feed_behind")
        feed.write_text(good)
        bound = driver.call("update-check", root=str(root), server=self.base + "/", current="0.8.9", installed=True, exam_bound=True)
        self.check("an exam-bound app never checks", bound == {"result": "refused", "reason": "locked"})
        self.check("the update flow fetched only from the exam server", all(p.startswith("/app/windows/") for p in self.update_fetches))

    # ------------------------------------------------------------------ pinned certificate (HTTPS only)
    def tls_pins(self):
        if self.scheme != "https":
            return
        cert = (self.folder / "tls.pem").read_bytes()
        context = ssl.create_default_context(cafile=str(self.folder / "tls.pem"))
        port = int(self.base.rsplit(":", 1)[1])
        with socket.create_connection(("127.0.0.1", port), timeout=5) as raw, context.wrap_socket(raw, server_hostname="127.0.0.1") as tls:
            leaf = tls.getpeercert(binary_form=True)
        pin = b64(hashlib.sha256(leaf).digest())
        driver = self.flow_driver()
        decide = lambda **kw: driver.call("tls-decide", **{"pins": [pin], "leaf": b64(leaf), "chain": [b64(leaf)], "anchors": [], "hostname_matches": True, "platform_trusted": True, **kw})["decision"]
        self.check("the live certificate, verified against the test CA, matches its pin", decide() == "accept")
        self.check("an unpinned certificate is refused", decide(pins=[b64(hashlib.sha256(b"other").digest())]) == "reject:NoPinnedAnchor")
        self.check("a wrong host name is refused before the pin is looked at", decide(hostname_matches=False) == "reject:HostnameMismatch")
        self.check("a chain the platform does not trust is refused even when pinned", decide(platform_trusted=False, anchors=[b64(leaf)]) == "reject:UntrustedChain")
        wrong = ssl.create_default_context()
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=5) as raw, wrong.wrap_socket(raw, server_hostname="127.0.0.1"):
                refused = False
        except ssl.SSLError:
            refused = True
        self.check("the same server is refused by a client that does not trust the test CA", refused)
