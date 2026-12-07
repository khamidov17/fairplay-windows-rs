import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.parse
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


shared = load("app_e2e_shared", "server-e2e.py")
managed = load("app_e2e_managed", "managed-server-e2e.py")
orchestration = load("app_e2e_orchestration", "e2e-all.py")


def declared_challenge(kid, secret, origin, key, page, start, end):
    payload = shared.b64(json.dumps({"k": kid, "e": key, "n": shared.b64(secrets.token_bytes(16)), "t": int(time.time()), "o": origin, "p": page, "s": 1, "b": start, "u": end}, separators=(",", ":")).encode())
    return "fpx1." + payload + "." + shared.mac(shared.derive(secret, b"fairplay-connect v2 exam challenge"), "v2-challenge\n" + payload)


def connect_clock(result):
    toolbar = result.get("toolbar_state")
    if toolbar is None:
        toolbar = next(command for command in reversed(result["commands"]) if command["kind"] == "toolbar")
    if toolbar["mode"] != "ConnectExam" or toolbar["time"] is None:
        raise AssertionError("App does not currently expose a Connect exam clock")
    value = toolbar["time"]
    minute, second = value.split(":")
    if not minute.isascii() or not minute.isdigit() or len(second) != 2 or not second.isascii() or not second.isdigit() or int(second) >= 60:
        raise AssertionError("App Connect clock was malformed")
    return int(minute) * 60 + int(second)


class AppDriver(shared.Driver):
    def __init__(self, binary, fixture):
        super().__init__(binary)
        self.fixture = fixture
        self.requests = []
        self.tamper = None
        self.toolbar = None
        self.navigation_targets = {}

    def call(self, command, **fields):
        self.process.stdin.write(json.dumps({"command": command, "wall_ms": self.fixture.ts(), **fields}) + "\n")
        self.process.stdin.flush()
        for _ in range(256):
            try:
                line = self.answers.get(timeout=30)
            except queue.Empty:
                raise RuntimeError("application driver timed out") from None
            if line is None:
                raise RuntimeError("application driver exited or exceeded response bound")
            answer = json.loads(line)
            if answer.get("kind") == "result":
                for command in answer.get("commands", []):
                    if command["kind"] == "toolbar":
                        self.toolbar = command.copy()
                    elif command["kind"] == "navigate":
                        self.navigation_targets[command["view"]] = command["url"]
                    elif command["kind"] == "close":
                        self.navigation_targets.pop(command["view"], None)
                answer["navigation_targets"] = self.navigation_targets.copy()
                answer["toolbar_state"] = self.toolbar
                return answer
            if answer.get("kind") != "http":
                raise RuntimeError("unexpected application driver output")
            request = answer["request"]
            status, body, headers = self.fixture.request(request["path"], request["body"].encode() if request["body"] else None, request["headers"], method=request["method"])
            self.requests.append({"path": request["path"], "status": status, "body": body})
            if self.tamper and self.tamper in request["path"]:
                body = {**body, "proofs": ["0" * 64], "proof": "0" * 64}
                self.tamper = None
            self.process.stdin.write(json.dumps({"kind": "http-response", "status": status, "body": body, "retry_after": headers.get("Retry-After")}) + "\n")
            self.process.stdin.flush()
        raise RuntimeError("application driver exceeded request budget")

    def response(self, path):
        return next(item for item in reversed(self.requests) if path in item["path"])


class AppFixture(managed.ManagedFixture):
    def __init__(self, source, binary, folder, scheme):
        super().__init__(source, binary, folder, scheme)
        self.binary = binary

    def app(self):
        if self.driver:
            self.driver.stop()
        self.driver = AppDriver(self.binary, self)
        result = self.driver.call("init", key=self.key)
        self.check("actual App startup reaches start page with explicit simulated effects", any(command["kind"] == "start" for command in result["commands"]) and result["effects"] == "simulated" and result["storage"] == "simulated-in-memory")
        self.check("App uses release signed-verdict policy on the mapped fixture transport", result["signed_verdicts"] and not result["locked"])
        return result

    def page(self, view, message, **fields):
        return self.driver.call("page", view=view, message=message, **fields)

    def managed_flow(self):
        self.app()
        page = self.driver.call("server-page")
        view = next(view["id"] for view in page["views"] if view["kind"] == "ServerPage")
        exam = self.create_exam("Actual App sealed hand-in")
        status, challenge, _ = self.request(f"/api/student/exams/{exam['id']}/challenge", headers=self.student)
        self.check("server supplies challenge for App bridge attestation", status == 200)
        attested = self.page(view, {"action": "attest", "nonce": challenge["nonce"]})
        attestation = next(message for message in attested["messages"] if message.get("type") == "attestation")
        status, attempt, _ = self.request(f"/api/student/exams/{exam['id']}/start", {"start_code": exam["start_code"], "client": attestation}, self.student)
        self.check("actual App attestation starts real managed attempt", status == 200 and "attempt_id" in attempt)
        credentials = {"attempt_id": attempt["attempt_id"], "session": attempt["session"], "token": self.student["Authorization"].removeprefix("Bearer ")}
        refused = self.page(view, {"action": "lock", **credentials}, source="https://untrusted.invalid/student")
        self.check("App refuses managed lock message from foreign page origin", not refused["locked"])
        locked = self.page(view, {"action": "lock", **credentials})
        self.check("trusted page lock runs actual managed App flow and writes lock marker", locked["locked"] and locked["owner"] == "Some(Managed)" and "locked.marker" in locked["files"])
        observed = self.driver.call("tick", millis=1)
        self.check("App heartbeat reaches real server and signed offline key is accepted", observed["offline_key"] and self.driver.response("/app-beat")["status"] == 200 and self.driver.response("/offline-key")["status"] == 200)
        refused = self.page(view, {"action": "unlock"})
        self.check("App signed hand-in query keeps an in-progress attempt locked", refused["locked"] and self.driver.response("/handin")["status"] == 200)
        self.page(view, {"action": "hello"})
        self.page(view, {"action": "flushEvents"})
        self.driver.call("offline", offline=True)
        queued = self.driver.call("event", event="session_locked", detail="App E2E offline event")
        self.check("App routes guard evidence to the trusted managed-page bridge", any(message.get("event", {}).get("detail") == "App E2E offline event" for message in queued["messages"]))
        answers = '{ "' + attempt["questions"][0]["id"] + '" : 1 }'
        sealed = self.page(view, {"action": "seal", "attempt_id": attempt["attempt_id"], "client_seq": 7, "answers_json": answers})
        self.check("App seals exact answers and records simulated durable state while offline", sealed["sealed"] == 1 and "sealed.json" in sealed["files"] and sealed["locked"])
        self.driver.call("offline", offline=False)
        uploaded = self.driver.call("tick", millis=10_001)
        self.check("App reconnect uploads sealed answers to real server and retires matching state", uploaded["sealed"] == 0 and self.driver.response("/sealed-submit")["status"] == 200)
        status, results, _ = self.request(f"/api/exams/{exam['id']}/results", headers=self.teacher)
        row = next(row for row in results["attempts"] if row["attempt_id"] == attempt["attempt_id"])
        self.check("teacher results confirm actual App-sealed answer grade", status == 200 and row["score"] == 2)
        self.driver.tamper = "/handin"
        refused = self.page(view, {"action": "unlock"})
        self.check("App refuses modified real-server hand-in proof after submission", refused["locked"] and self.driver.tamper is None)
        released = self.page(view, {"action": "unlock"})
        self.check("fresh real-server signed hand-in releases actual App lock ownership", not released["locked"] and released["owner"] == "None" and "locked.marker" not in released["files"])
        self.driver.call("tick", millis=6000)
        status, events, _ = self.request(f"/api/exams/{exam['id']}/attempts/{attempt['attempt_id']}/events", headers=self.teacher)
        self.check("App native outbox delivers sealed-upload audit to teacher API", status == 200 and any(item["type"] == "client_client_sealed_uploaded" for item in events["events"]))

    def generic_flow(self):
        self.app()
        page = self.driver.call("server-page")
        view = next(view["id"] for view in page["views"] if view["kind"] == "ServerPage")
        url = f"{self.scheme}://generic.example.test/exam/start"
        status, created, _ = self.request("/api/exams", {"title": "Actual App generic exam", "duration_min": 30, "class_id": self.class_id, "mode": "external", "external_url": url, "exam_type": "practice", "questions": []}, self.teacher)
        self.check("teacher creates real generic website exam", status in (200, 201))
        status, exam, _ = self.request(f"/api/exams/{created['id']}/open", {}, self.teacher)
        self.check("teacher opens real generic exam with exit authority", status == 200 and "invigilator_code" in exam)
        status, challenge, _ = self.request(f"/api/student/exams/{exam['id']}/challenge", headers=self.student)
        self.check("generic exam supplies real App start challenge", status == 200)
        attested = self.page(view, {"action": "attest", "nonce": challenge["nonce"]})
        attestation = next(message for message in attested["messages"] if message.get("type") == "attestation")
        status, attempt, _ = self.request(f"/api/student/exams/{exam['id']}/start", {"start_code": exam["start_code"], "client": attestation}, self.student)
        self.check("actual App attestation starts generic server attempt", status == 200 and "attempt_id" in attempt)
        credentials = {"attempt_id": attempt["attempt_id"], "session": attempt["session"], "token": self.student["Authorization"].removeprefix("Bearer ")}
        self.driver.call("prelock-app", present=True)
        open_message = {"action": "openExternal", **credentials, "kind": "generic", "url": url, "site_state": "registered", "exam_type": "practice", "title": "Generic App fixture"}
        consent = self.page(view, open_message)
        self.check("generic pre-lock consent follows actual server reachability probe", not consent["locked"] and not consent["offline_key"] and any(dialog["kind"] == "PreLock" for dialog in consent["dialogs"]) and self.driver.response("/api/app/update")["status"] == 200)
        self.driver.call("offline", offline=True)
        self.driver.call("tick", millis=31_000)
        stale = self.driver.call("dialog", button="keep")
        self.check("generic delayed consent refuses lock after server reachability expires offline", not stale["locked"] and not any(item["kind"] == "External" for item in stale["views"]) and any(command["kind"] == "notice" and "no_way_out" in command["text"] for command in stale["commands"]))
        self.driver.call("offline", offline=False)
        retry = self.page(view, open_message)
        self.check("generic retry refreshes real-server reachability and asks consent again", not retry["locked"] and any(dialog["kind"] == "PreLock" for dialog in retry["dialogs"]) and self.driver.response("/api/app/update")["status"] == 200)
        opened = self.driver.call("dialog", button="keep")
        self.driver.call("prelock-app", present=False)
        self.check("registered generic App flow locks and preserves HTTP or HTTPS exam URL", opened["locked"] and opened["owner"] == "Some(Managed)" and any(item["kind"] == "External" for item in opened["views"]) and any(command.get("url") == url for command in opened["commands"]))
        self.driver.call("tick", millis=1)
        refused = self.driver.call("close")
        sheet = next(dialog for dialog in refused["dialogs"] if dialog["kind"] == "QuitSheet")
        self.check("generic App quit sheet offers no unauthorised Leave", refused["locked"] and all(button["label"] != "Leave" for button in sheet["buttons"]))
        forged = self.driver.call("dialog", button="99")
        self.check("forged generic quit choice cannot unlock", forged["locked"])
        self.driver.call("offline", offline=True)
        queued = self.driver.call("event", event="session_locked", detail="Generic App offline audit")
        self.check("generic App guard evidence queues in native outbox while offline", queued["outbox"] >= 1)
        self.driver.call("offline", offline=False)
        deadline = time.monotonic() + 10
        while self.driver.call("tick", millis=1000)["outbox"] and time.monotonic() < deadline:
            time.sleep(0.1)
        status, events, _ = self.request(f"/api/exams/{exam['id']}/attempts/{attempt['attempt_id']}/events", headers=self.teacher)
        self.check("generic App reconnect delivers guard evidence to teacher audit", status == 200 and any(item.get("detail") == "Generic App offline audit" for item in events["events"]))
        prompt = self.driver.call("close")
        sheet = next(dialog for dialog in prompt["dialogs"] if dialog["kind"] == "QuitSheet")
        code = next(button["id"] for button in sheet["buttons"] if "code" in button["label"].lower())
        prompt = self.driver.call("dialog", button=code)
        self.check("generic App quit code path opens invigilator dialog", prompt["locked"] and any(dialog["kind"] == "ExitCode" for dialog in prompt["dialogs"]))
        wrong = "000000" if exam["invigilator_code"] != "000000" else "111111"
        refused = self.driver.call("dialog", button="submit", text=wrong)
        self.check("real server rejects wrong generic exit code and App keeps lock", refused["locked"] and self.driver.response("/exit")["status"] == 403)
        released = self.driver.call("dialog", button="submit", text=exam["invigilator_code"])
        self.check("real server signed generic exit releases actual App authority", not released["locked"] and released["owner"] == "None" and self.driver.response("/exit")["status"] == 200)
        external = next(item["id"] for item in released["views"] if item["kind"] == "External")
        self.check("signed release retains covered generic browser without returning Home", any(command["kind"] == "cover" and command["view"] == external and command["text"] for command in released["commands"]) and not any(command["kind"] in ("start", "close") for command in released["commands"]))
        waiting = self.driver.call("tick", millis=59_000)
        self.check("generic released browser remains covered for sixty seconds", not waiting["locked"] and any(item["id"] == external for item in waiting["views"]) and not any(command["kind"] in ("clear", "close", "start") or (command["kind"] == "cover" and command["view"] == external and command["text"] is None) for command in waiting["commands"]))
        wiping = self.driver.call("tick", millis=1000)
        self.check("generic release requests browser data wipe after cover interval", any(command["kind"] == "clear" and command["view"] == external for command in wiping["commands"]) and not any(command["kind"] == "start" or (command["kind"] == "cover" and command["view"] == external and command["text"] is None) for command in wiping["commands"]))
        finished = self.driver.call("tick", millis=10_000)
        self.check("generic wipe timeout closes retained browser and returns Home exactly once", not finished["locked"] and not any(item["id"] == external for item in finished["views"]) and sum(command["kind"] == "start" for command in finished["commands"]) == 1 and sum(command["kind"] == "close" and command["view"] == external and command["wipe"] for command in finished["commands"]) == 1)
        repeated = self.driver.call("tick", millis=90_000)
        self.check("completed generic abort does not repeat Home or reopen the exam", not repeated["locked"] and not any(command["kind"] in ("start", "close", "navigate") for command in repeated["commands"]))

    def connect_setup(self):
        self.origin = f"{self.scheme}://exam.example.test"
        status, site, _ = self.request("/api/dev/sites", {"origin": self.origin}, self.teacher)
        self.check("real server registers App Connect fixture origin", status == 201)
        key = json.loads(shared.unb64(site["connect_key"].split(".", 1)[1]))
        self.kid, self.secret = key["k"], shared.unb64(key["s"])
        self.check("App fixture connector self-test succeeds", self.site_call("test", {"version": "2.0.0"})[0] == 200)
        keys = ["/app/progress", "/app/early", "/app/offline", "/app/off"]
        self.check("App fixture connector discovers exam pages", self.site_call("ping", {"version": "2.0.0", "exam_keys": keys})[0] == 200)
        status, catalog, _ = self.request("/api/connect/exams", headers=self.teacher)
        exams = [exam for exam in catalog["exams"] if exam["site_origin"] == self.origin and exam["key"] in keys]
        self.check("actual teacher API lists every App fixture exam", status == 200 and len(exams) == len(keys))
        for exam in exams:
            if exam["key"] == "/app/off":
                continue
            status, updated, _ = self.request(f"/api/connect/exams/{exam['id']}", {"protected": True}, self.teacher, method="PATCH")
            self.check("teacher enables App fixture exam", status == 200 and updated["protected"])

    def parked_site_flow(self):
        self.app()
        page = self.origin + "/app/off"
        opened = self.driver.call("site-open", url=page)
        view = next(item["id"] for item in opened["views"] if item["kind"] == "Site")
        parked = self.driver.call("home")
        self.check("actual App parks the site at Home", not parked["locked"] and any(command["kind"] == "start" for command in parked["commands"]) and any(item["id"] == view for item in parked["views"]))
        count = len(self.driver.requests)
        late = self.driver.call("site-response", view=view, page=page, challenge=self.challenge("/app/off"))
        self.check("queued parked challenge cannot start consent or contact server", not late["locked"] and not late["dialogs"] and len(self.driver.requests) == count and not any(command["kind"] in ("navigate", "close") for command in late["commands"]))
        reopened = self.driver.call("site-open", url=page)
        self.check("actual App reuses the parked site before expiry", any(item["id"] == view for item in reopened["views"]) and any(command["kind"] == "navigate" and command["view"] == view for command in reopened["commands"]))
        consent = self.driver.call("site-response", view=view, page=page, challenge=self.challenge("/app/off"))
        self.check("reopened site accepts a fresh challenge and asks consent", not consent["locked"] and any(dialog["kind"] == "PreLock" for dialog in consent["dialogs"]))
        disabled = self.driver.call("dialog", button="keep")
        self.check("reopened site challenge still honors real server protection switch", not disabled["locked"] and self.driver.response("/api/device/attempts")["status"] == 409)

    def begin_connect(self, exam):
        consent = self.driver.call("connect", page=self.origin + exam, challenge=self.challenge(exam))
        self.check("actual App asks consent before Connect attempt or lock", not consent["locked"] and any(dialog["kind"] == "PreLock" for dialog in consent["dialogs"]))
        return self.driver.call("dialog", button="keep")

    def connect_flow(self):
        self.app()
        disabled = self.begin_connect("/app/off")
        self.check("default-off server exam never locks actual App", not disabled["locked"] and self.driver.response("/api/device/attempts")["status"] == 409)
        self.app()
        active = self.begin_connect("/app/progress")
        self.check("App signed Connect create locks then receives a ticket", active["locked"] and active["owner"] == "Some(Connect)" and self.driver.response("/ticket")["status"] == 200)
        ticket_url = next(command["url"] for command in active["commands"] if command["kind"] == "navigate" and "fp_ticket=" in command["url"])
        self.check("actual App ticket navigation preserves plain-http or https exam origin", ticket_url.startswith(self.origin + "/app/progress?"))
        ticket = urllib.parse.parse_qs(urllib.parse.urlsplit(ticket_url).query)["fp_ticket"][0]
        ref = shared.b64(hashlib.sha256(b"/app/progress").digest())[:22]
        status, redeemed = self.site_call("redeem", {"ticket": ticket, "exam": ref})
        self.check("real connector redeems App-issued locked ticket", status == 200)
        session = {"session": redeemed["session"], "exam": ref}
        self.check("connector reports real progress for App attempt", self.site_call("progress", session)[0] == 200)
        progress = self.driver.call("tick", millis=6000)
        self.check("actual App consumes signed progress and stays locked", progress["locked"] and self.driver.response("/state")["body"]["state"] == "progress")
        refused = self.driver.call("close")
        self.check("actual App refuses Exit after signed progress", refused["locked"] and all(button["id"] != "leave" for dialog in refused["dialogs"] for button in dialog["buttons"]))
        submission = {**session, "source": "kit", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()}
        self.check("real connector accepts submitted App attempt", self.site_call("submitted", submission)[0] == 200)
        self.driver.tamper = "/state"
        tampered = self.driver.call("tick", millis=6000)
        self.check("actual App refuses modified terminal Connect proof", tampered["locked"] and self.driver.tamper is None)
        released = self.driver.call("tick", millis=6000)
        self.check("fresh signed Connect submission releases actual App", not released["locked"])
        self.app()
        self.begin_connect("/app/early")
        confirm = self.driver.call("close")
        self.check("early App Exit requires a confirmation wait", confirm["locked"] and any(dialog["kind"] == "ExamExit" for dialog in confirm["dialogs"]))
        self.driver.call("tick", millis=10_000)
        released = self.driver.call("dialog", button="leave")
        self.check("App sends real signed early leave before releasing", not released["locked"] and self.driver.response("/leave")["status"] == 200 and self.driver.response("/leave")["body"]["reason"] == "left_before_answering")
        self.app()
        self.begin_connect("/app/offline")
        self.driver.call("offline", offline=True)
        waiting = self.driver.call("tick", millis=59_000)
        self.check("offline App Connect attempt remains locked before sixty seconds", waiting["locked"] and waiting["pending"] == 0)
        self.driver.call("tick", millis=2000)
        confirmed = self.driver.call("close")
        self.check("offline App Exit still asks explicit leave consent", confirmed["locked"] and any(button["id"] == "leave" for dialog in confirmed["dialogs"] for button in dialog["buttons"]))
        released = self.driver.call("dialog", button="leave")
        self.check("offline App Exit persists pending leave before releasing", not released["locked"] and released["pending"] == 1)
        self.driver.call("offline", offline=False)
        replayed = self.driver.call("tick", millis=30_000)
        self.check("actual App replays pending offline leave to real server", replayed["pending"] == 0 and self.driver.response("/leave")["status"] == 200 and self.driver.response("/leave")["body"]["reason"] == "left_offline")

    def site_declared_flow(self):
        self.app()
        key, page = "/site-exam/app_student", "/student/participation"
        start, end = int(time.time()) - 60, int(time.time()) + 600
        times = {"key": key, "starts_at": datetime.fromtimestamp(start, timezone.utc).isoformat(), "ends_at": datetime.fromtimestamp(end, timezone.utc).isoformat(), "source": "site", "allow": ["docs.python.org", "duke.box.com"]}
        self.check("site ping declares per-exam reference websites for App", self.site_call("ping", {"times": [times]})[0] == 200)

        def reference_sources(result):
            targets = result["navigation_targets"]
            return {targets[view["id"]] for view in result["views"] if view["kind"] == "ConnectExam" and targets.get(view["id"], "").startswith("https://") and not targets[view["id"]].startswith(self.origin + "/")}

        def begin(until):
            challenge = declared_challenge(self.kid, self.secret, self.origin, key, page, start, until)
            consent = self.driver.call("connect", page=self.origin + page, challenge=challenge)
            self.check("site-declared App start asks consent before locking", not consent["locked"] and any(dialog["kind"] == "PreLock" for dialog in consent["dialogs"]))
            return self.driver.call("dialog", button="keep")

        def created():
            return next(item for item in reversed(self.driver.requests) if item["path"] == "/api/device/attempts")

        def redeem(result):
            target = next(command["url"] for command in result["commands"] if command["kind"] == "navigate" and "fp_ticket=" in command["url"])
            self.check("site-declared App ticket returns to the requested path on the original scheme", target.startswith(self.origin + page + "?") and urllib.parse.urlsplit(target).path != key)
            ticket = urllib.parse.parse_qs(urllib.parse.urlsplit(target).query)["fp_ticket"][0]
            reference = shared.b64(hashlib.sha256(key.encode()).digest())[:22]
            status, answer = self.site_call("redeem", {"ticket": ticket, "exam": reference})
            self.check("connector redeems actual App ticket for the synthetic exam reference", status == 200)
            return {"session": answer["session"], "exam": reference}

        locked = begin(end)
        first = created()
        self.check("site-declared App attempt starts without a teacher switch and locks", first["status"] == 201 and first["body"]["deadline"] == end and locked["locked"] and locked["owner"] == "Some(Connect)")
        print("REFERENCE EVIDENCE " + json.dumps({"allowed": first["body"].get("allowed"), "views": [{"id": v["id"], "kind": v["kind"], "ready": v["ready"]} for v in locked["views"]], "references": sorted(reference_sources(locked)), "opens": [c for c in locked["commands"] if c["kind"] == "open"]}), flush=True)
        self.check("signed allowed websites open separate App reference views", {"https://docs.python.org/", "https://duke.app.box.com/"}.issubset(reference_sources(locked)))
        references = {target: view for view, target in locked["navigation_targets"].items()}
        box = references["https://duke.app.box.com/"]
        docs = references["https://docs.python.org/"]
        box_url = "https://duke.app.box.com/"
        idp = "https://shib.oit.duke.edu/idp"
        duo = "https://api-appfixture.duosecurity.com/auth"

        def navigate(view, target, source, nav_id, **fields):
            return self.driver.call("navigation", view=view, url=target, source=source, nav_id=nav_id, **fields)["navigation_allowed"]

        self.check("signed Box reference refuses a direct Duo script jump", not navigate(box, duo, box_url, 801))
        self.check("signed Box reference starts its own navigation", navigate(box, box_url, box_url, 802))
        self.check("signed Box reference confirms an IdP redirect on the same navigation", navigate(box, idp, box_url, 802, redirected=True))
        self.driver.call("navigation-completed", view=box, url=idp, source=box_url, nav_id=802)
        self.check("confirmed Box IdP chain may hand over to Duo by script", navigate(box, duo, idp, 803))
        self.check("confirmed Box chain still rejects account settings", not navigate(box, "https://account.box.com/account", idp, 804))
        self.check("Box reference returns to its own site", navigate(box, box_url, duo, 805))
        self.driver.call("navigation-completed", view=box, url=box_url, source=duo, nav_id=805)
        self.check("returning to Box retires prior chain authority", not navigate(box, duo, idp, 806))
        docs_url = "https://docs.python.org/"
        saml = "https://saml.reference-fixture.test/login"
        self.check("ordinary reference does not inherit Box Duo jump permission", not navigate(docs, duo, docs_url, 807))
        self.check("ordinary reference starts an allowed navigation", navigate(docs, docs_url, docs_url, 808))
        self.check("ordinary reference accepts confirmed SAML redirect", navigate(docs, saml, docs_url, 808, redirected=True))
        self.driver.call("navigation-completed", view=docs, url=saml, source=docs_url, nav_id=808)
        self.check("ordinary reference still refuses unconfirmed third-party links", not navigate(docs, "https://outside.reference-fixture.test/", saml, 809, navigation_kind="link", user_initiated=True))
        session = redeem(locked)
        self.check("site-declared connector records App attempt progress", self.site_call("progress", session)[0] == 200)
        progressed = self.driver.call("tick", millis=6000)
        self.check("App consumes signed site-declared progress and shows elapsed lock time", progressed["locked"] and self.driver.response("/state")["body"]["state"] == "progress" and connect_clock(progressed) == 6 and progressed["connect_deadline"] == end)
        later = end + 1800
        status, extended = self.site_call("extend", {**session, "end": datetime.fromtimestamp(later, timezone.utc).isoformat()})
        self.check("site-declared connector grants additional time to the open App attempt", status == 200 and extended["extended"])
        self.check("site ping changes the signed App reference list", self.site_call("ping", {"times": [{**times, "allow": ["reference.example.org"]}]})[0] == 200)
        self.driver.tamper = "/state"
        refused = self.driver.call("tick", millis=6000)
        self.check("App refuses tampered deadline-extension proof while elapsed time advances", refused["locked"] and self.driver.tamper is None and connect_clock(refused) == 12 and refused["connect_deadline"] == end)
        self.check("tampered signed allowed list cannot replace App reference tabs", {"https://docs.python.org/", "https://duke.app.box.com/"}.issubset(reference_sources(refused)) and "https://reference.example.org/" not in reference_sources(refused))
        updated = self.driver.call("tick", millis=6000)
        state = self.driver.response("/state")["body"]
        updated = self.driver.call("tick", millis=1)
        self.check("App accepts signed extended deadline without changing elapsed lock time", updated["locked"] and state["deadline"] == later and state["state"] == "progress" and updated["connect_deadline"] == later and connect_clock(updated) == 18)
        self.check("fresh signed allowed list replaces revoked App reference views", "https://reference.example.org/" in reference_sources(updated) and not {"https://docs.python.org/", "https://duke.app.box.com/"}.intersection(reference_sources(updated)))
        status, shorter = self.site_call("extend", {**session, "end": datetime.fromtimestamp(end, timezone.utc).isoformat()})
        self.check("a shorter site-declared end cannot shorten the App attempt deadline", status == 200 and not shorter["extended"] and shorter["deadline"] == extended["deadline"])
        unchanged = self.driver.call("tick", millis=6000)
        self.check("App retains extended deadline and elapsed time after a shorter request", unchanged["locked"] and self.driver.response("/state")["body"]["deadline"] == later and unchanged["connect_deadline"] == later and connect_clock(unchanged) == 24)
        submission = {**session, "source": "site", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()}
        self.check("site-authoritative hand-in submits the progressed App attempt", self.site_call("submitted", submission)[0] == 200)
        self.driver.tamper = "/state"
        refused = self.driver.call("tick", millis=6000)
        self.check("site-authoritative hand-in still requires a valid signed App state", refused["locked"] and self.driver.tamper is None)
        released = self.driver.call("tick", millis=6000)
        self.check("signed site-authoritative hand-in releases the actual App owner", not released["locked"] and released["owner"] == "None" and self.driver.response("/state")["body"]["state"] == "submitted")
        self.check("signed release closes App reference views", not reference_sources(released))
        status, terminal = self.site_call("extend", {**session, "end": datetime.fromtimestamp(later + 600, timezone.utc).isoformat()})
        self.check("additional time does not reopen an already submitted App attempt", status == 200 and not terminal["extended"])
        cleaned = self.driver.call("tick", millis=60_001)
        self.check("App completes its sixty-second session cleanup before site reentry", not cleaned["locked"] and any(command["kind"] == "start" for command in cleaned["commands"]))
        reentry = begin(later)
        second = created()
        self.check("site reopening creates and locks a distinct actual App reentry", second["status"] == 201 and second["body"]["reentry"] and second["body"]["attempt_id"] != first["body"]["attempt_id"] and reentry["locked"] and reentry["owner"] == "Some(Connect)")
        self.check("App shows the source reentry notice for reopened site exam", any(command["kind"] == "notice" and command["text"] == "This is a new attempt" for command in reentry["commands"]))
        resumed = redeem(reentry)
        self.check("site can hand in the reopened App attempt without a learned submit rule", self.site_call("submitted", {**resumed, "source": "site", "event_id": secrets.token_hex(16), "at": datetime.now(timezone.utc).isoformat()})[0] == 200)
        completed = self.driver.call("tick", millis=6000)
        self.check("signed reopened hand-in releases App ownership again", not completed["locked"] and completed["owner"] == "None")
        cleaned = self.driver.call("tick", millis=60_001)
        self.check("reopened App hand-in completes its own session cleanup", not cleaned["locked"] and any(command["kind"] == "start" for command in cleaned["commands"]))
        expired = begin(int(time.time()) - 1)
        refusal = created()
        self.check("expired personal site window refuses before actual App lockdown", refusal["status"] == 409 and refusal["body"]["code"] == "exam_ended" and not expired["locked"] and expired["owner"] == "None")

    def run(self):
        self.wait()
        self.teacher = self.login("owner")
        self.student = self.login("managed-one")
        status, school, _ = self.request("/api/classes", {"name": "Actual App isolated class"}, self.teacher)
        self.check("teacher creates actual App fixture class", status == 201)
        self.class_id = school["id"]
        status, _, _ = self.request("/api/student/classes/join", {"code": school["join_code"]}, self.student)
        self.check("App fixture student joins real class", status == 200)
        self.managed_flow()
        self.generic_flow()
        self.connect_setup()
        self.parked_site_flow()
        self.connect_flow()
        self.site_declared_flow()
        return self.results


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--driver", type=Path, default=ROOT / "target" / "debug" / "app-driver")
    parser.add_argument("--schemes", type=orchestration.schemes, default=["http", "https"])
    args = parser.parse_args(argv)
    source = args.source.resolve()
    if not all((source / "server" / name).is_dir() for name in ("app", "tools")):
        parser.error("source must contain server/app and server/tools")
    binary = orchestration.workspace_path(args.driver, "driver")
    if not binary.is_file():
        parser.error("build fp-harness --features app-driver --bin app-driver first")
    if shutil.disk_usage(ROOT).free < 2 * 1024 ** 3:
        raise SystemExit("fewer than 2 GiB free; App E2E stopped")
    sys.addaudithook(orchestration.source_guard(source))
    (ROOT / "out").mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="app-server-e2e-", dir=ROOT / "out"))
    report = {"scope": "actual fp_app::App with release signed-verdict policy; logical HTTPS app origin mapped by Python to copied real server HTTP or verified HTTPS; browser, Windows effects and persistence simulated", "results": {}}
    failure = None
    for scheme in args.schemes:
        fixture = None
        try:
            fixture = AppFixture(source, binary, folder / scheme, scheme)
            results = fixture.run()
            report["results"][scheme] = {"passed": len(results), "assertions": results}
        except BaseException as error:
            report["results"][scheme] = {"error": type(error).__name__, "passed": len(fixture.results) if fixture else 0}
            traceback.print_exc()
            failure = error
        finally:
            if fixture:
                try:
                    fixture.stop()
                except BaseException as error:
                    result = report["results"][scheme]
                    result["cleanup_error"] = type(error).__name__
                    traceback.print_exc()
                    if failure is None:
                        failure = error
    (folder / "report.json").write_text(json.dumps(report, indent=2))
    print(f"Application evidence: {folder / 'report.json'}", flush=True)
    if failure:
        raise SystemExit(1)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
