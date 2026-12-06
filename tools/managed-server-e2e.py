import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("fairplay_server_e2e", Path(__file__).with_name("server-e2e.py"))
shared = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shared)
audit_spec = importlib.util.spec_from_file_location("fairplay_loopback", Path(__file__).with_name("local-server.py"))
audit = importlib.util.module_from_spec(audit_spec)
audit_spec.loader.exec_module(audit)
sys.addaudithook(audit.loopback_only)


class ManagedFixture(shared.Fixture):
    def __init__(self, source, binary, folder, scheme):
        super().__init__(source, binary, folder, scheme, students=("managed-one", "managed-two"))
        self.binary = binary
        self.now = 0

    def tick(self, delta=1):
        self.now += delta
        return self.now

    def login(self, username):
        status, answer, _ = self.request("/api/auth/login", {"username": username, "password": self.password})
        self.check("fixture sign-in succeeds", status == 200 and isinstance(answer.get("token"), str))
        return {"Authorization": "Bearer " + answer["token"]}

    def create_exam(self, title):
        status, answer, _ = self.request("/api/exams", {"title": title, "duration_min": 30, "class_id": self.class_id,
            "questions": [{"type": "mcq", "prompt": "2 + 2?", "points": 2, "options": ["3", "4", "5"], "correct_index": 1}]}, self.teacher)
        self.check("teacher creates managed exam through real API", status in (200, 201) and "id" in answer)
        status, exam, _ = self.request(f"/api/exams/{answer['id']}/open", {}, self.teacher)
        self.check("teacher opens managed exam through real API", status == 200 and "start_code" in exam)
        return exam

    def start(self, exam, driver=None, replay=False):
        driver = driver or self.driver
        status, challenge, _ = self.request(f"/api/student/exams/{exam['id']}/challenge", headers=self.student)
        self.check("real server issues managed start challenge", status == 200 and "nonce" in challenge)
        attestation = driver.call("attest", nonce=challenge["nonce"])["attestation"]
        request = {"start_code": exam["start_code"], "client": attestation}
        status, attempt, _ = self.request(f"/api/student/exams/{exam['id']}/start", request, self.student)
        self.check("Rust attestation starts real managed attempt", status == 200 and "attempt_id" in attempt and "session" in attempt)
        if replay:
            status, _, _ = self.request(f"/api/student/exams/{exam['id']}/start", request, self.student)
            self.check("actual server rejects replayed Rust start proof", status == 403)
        return attempt

    def bind(self, attempt, token=None):
        return self.driver.call("bind", attempt=attempt["attempt_id"], session=attempt["session"],
            token=(token or self.student)["Authorization"].removeprefix("Bearer "), now_ms=self.tick())

    def send_request(self, request):
        status, answer, headers = self.request(request["path"], request["body"].encode() if request["body"] else None,
            request["headers"], method=request["method"])
        return status, answer, headers

    def reply(self, request, status, body, headers=None):
        retry = (headers or {}).get("Retry-After")
        return self.driver.call("reply", id=request["id"], now_ms=self.tick(), status=status, body=body,
            retry_after=int(retry) if retry and retry.isdecimal() else None)

    def exchange(self, command, **fields):
        request = self.driver.call(command, now_ms=self.tick(), **fields)["request"]
        status, body, headers = self.send_request(request)
        result = self.reply(request, status, body, headers)
        return status, body, result

    def locked(self):
        return self.driver.call("inspect")["locked"]

    def hand_in_flow(self):
        exam = self.create_exam("Managed signed hand-in")
        status, _, _ = self.request(f"/api/student/exams/{exam['id']}/start", {"start_code": exam["start_code"]}, self.student)
        self.check("real server refuses unsigned browser start", status == 403)
        attempt = self.start(exam, replay=True)
        self.bind(attempt)
        self.driver.call("lock")
        self.check("headless native lock remains explicitly simulated", self.locked())
        self.driver.call("bind", attempt="different-attempt", token="arbitrary-token", session=attempt["session"], now_ms=self.tick(), expected_error="Invalid")
        self.check("immutable locked-attempt binding rejects another attempt", self.driver.call("inspect")["locked_attempt"] == attempt["attempt_id"])
        status, _, answer = self.exchange("beat", server_ms=self.ts(), real_locked=True, checks="console=1,sep=1,blk=0,simulated=1")
        self.check("real server accepts Rust signed managed heartbeat", status == 200 and answer["status"] == "in_progress" and not answer["check_hand_in"])
        request = self.driver.call("offline-key", now_ms=self.tick(), server_ms=self.ts())["request"]
        status, body, headers = self.send_request(request)
        altered = dict(body)
        altered["proof"] = "0" * 64
        rejected = self.reply(request, status, altered, headers)
        self.check("tampered actual offline-key proof is refused", status == 200 and not rejected["offline_key_accepted"] and not self.driver.call("inspect")["offline_key_present"])
        self.tick(10_001)
        status, _, answer = self.exchange("offline-key", server_ms=self.ts())
        self.check("fresh real server offline-key proof is accepted", status == 200 and answer["offline_key_accepted"])
        self.student = self.login("managed-one")
        self.bind(attempt)
        self.check("token refresh retains accepted offline key", self.driver.call("inspect")["offline_key_present"])
        self.driver.call("offline-key", now_ms=self.tick(), server_ms=self.ts(), expected_error="NotDue")
        status, _, answer = self.exchange("hand-in")
        self.check("real in-progress hand-in answer keeps simulated lock", status == 200 and answer["hand_in"] == "not-yet" and self.locked())
        self.bind(attempt, self.other)
        status, _, answer = self.exchange("hand-in")
        self.check("foreign student unsigned 404 cannot release lock", status == 404 and answer["hand_in"] == "not-yet" and self.locked())
        self.bind(attempt)
        headers = {**self.student, "X-FairPlay-Session": attempt["session"]}
        qid = attempt["questions"][0]["id"]
        status, saved, _ = self.request(f"/api/student/attempts/{attempt['attempt_id']}/answers", {"answers": {qid: 1}, "client_seq": 1}, headers, method="PUT")
        self.check("actual managed answers save through server API", status == 200 and saved.get("saved") is True)
        status, _, _ = self.request(f"/api/student/attempts/{attempt['attempt_id']}/submit", {"answers": {qid: 1}, "client_seq": 2}, headers)
        self.check("actual managed attempt submits through server API", status == 200)
        request = self.driver.call("hand-in", now_ms=self.tick())["request"]
        status, body, headers = self.send_request(request)
        altered = dict(body)
        altered["proofs"] = []
        result = self.reply(request, status, altered, headers)
        self.check("unsigned mutation of terminal hand-in cannot release", status == 200 and body["status"] == "submitted" and result["hand_in"] == "not-yet" and self.locked())
        status, _, result = self.exchange("hand-in")
        self.check("fresh nonce-bound server hand-in grants release intent", status == 200 and result.get("release") == "Submitted" and self.locked())
        self.driver.call("release")
        self.check("current signed permit releases simulation once", not self.locked())
        self.driver.call("release", expected_error="Invalid")
        self.driver.call("clear")

    def event_flow(self):
        exam = self.create_exam("Managed event outbox")
        attempt = self.start(exam)
        self.bind(attempt)
        self.driver.call("lock")
        timestamp = "2026-12-06T00:00:00Z"
        for detail in ["Alt+Tab", "Win", "Ctrl+Esc"]:
            queued = self.driver.call("event", kind="blocked_shortcut", detail=detail, client_time=timestamp, now_ms=self.tick())
        self.check("Rust outbox coalesces blocked shortcuts in explicitly simulated store", queued["events_queued"] == 1 and queued["storage"] == "simulated-in-memory")
        self.check("coalesced shortcut waits for its ten-second window", self.driver.call("event-next", now_ms=self.tick())["request"] is None)
        self.tick(10_001)
        self.driver.call("event", kind="session_locked", detail="fixture screen lock", client_time=timestamp, now_ms=self.tick())
        request = self.driver.call("event-next", now_ms=self.tick())["request"]
        status, body, _ = self.send_request(request)
        self.check("actual server accepts exact Rust batched event body and session header", status == 200 and body.get("stored") == 2)
        self.driver.call("event", kind="session_unlocked", detail="queued during flight", client_time=timestamp, now_ms=self.tick())
        reply = self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
        self.check("successful actual batch retains events added during request flight", reply["delivered"] == 2 and reply["events_queued"] == 1)
        request = self.driver.call("event-next", now_ms=self.tick())["request"]
        status, _, _ = self.send_request(request)
        self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
        status, events, _ = self.request(f"/api/exams/{exam['id']}/attempts/{attempt['attempt_id']}/events", headers=self.teacher)
        self.check("teacher API observes coalesced detail and original client timestamp", status == 200 and any(event["type"] == "blocked_shortcut" and event["detail"] == "Ctrl+Esc (x3 in 10 s)" and event["client_time"] == timestamp for event in events["events"]))
        self.bind(attempt, {"Authorization": "Bearer expired-event-token"})
        self.driver.call("event", kind="session_locked", detail="token retry fixture", client_time=timestamp, now_ms=self.tick())
        self.bind(attempt)
        request = self.driver.call("event-next", now_ms=self.tick())["request"]
        status, _, _ = self.send_request(request)
        reply = self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
        self.check("actual 401 refreshes only captured current-attempt event credentials", status == 401 and reply["refreshed"] and reply["events_queued"] == 1)
        request = self.driver.call("event-next", now_ms=self.tick())["request"]
        status, body, _ = self.send_request(request)
        reply = self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
        self.check("refreshed event retry reaches actual server and drains queue", status == 200 and body.get("stored") == 1 and reply["events_queued"] == 0)
        self.bind(attempt, self.other)
        for detail in ["foreign-one", "foreign-two"]:
            self.driver.call("event", kind="session_locked", detail=detail, client_time=timestamp, now_ms=self.tick())
        request = self.driver.call("event-next", now_ms=self.tick())["request"]
        status, _, _ = self.send_request(request)
        reply = self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
        self.check("actual foreign-student 404 splits batch without losing untested entries", status == 404 and reply["discarded"] == 0 and reply["events_queued"] == 2)
        for remaining in [1, 0]:
            request = self.driver.call("event-next", now_ms=self.tick())["request"]
            status, _, _ = self.send_request(request)
            reply = self.driver.call("event-reply", id=request["id"], status=status, retry_after=None, now_ms=self.tick())
            self.check(f"permanent single-event refusal drains only its own record leaving {remaining}", status == 404 and reply["discarded"] == 1 and reply["events_queued"] == remaining)
        self.driver.call("clear")

    def sealed_flow(self):
        exam = self.create_exam("Managed sealed answers")
        attempt = self.start(exam)
        self.bind(attempt)
        self.driver.call("lock")
        status, _, answer = self.exchange("offline-key", server_ms=self.ts())
        self.check("sealed flow obtains actual signed offline key", status == 200 and answer["offline_key_accepted"])
        qid = attempt["questions"][0]["id"]
        answers_json = '{ "' + qid + '" : 1 }'
        seal_fields = {"answers_json": answers_json, "sealed_at_ms": self.ts(), "clock_from_server": True}
        sealed = self.driver.call("seal", client_seq=5, **seal_fields)
        self.check("Rust seal explicitly reports simulated in-memory storage", sealed["sealed"] and sealed["storage"] == "simulated-in-memory")
        old = self.driver.call("seal-upload", attempt=attempt["attempt_id"])["request"]
        self.driver.call("seal", client_seq=4, expected_error="Stale", **seal_fields)
        self.driver.call("seal", client_seq=6, **seal_fields)
        request = self.driver.call("seal-upload", attempt=attempt["attempt_id"])["request"]
        raw_body = request["body"]
        body = json.loads(raw_body)
        self.check("Rust seal preserves exact answer whitespace in signed wire payload", body["answers_json"] == answers_json and body["client_seq"] == 6)
        changed = {**body, "proof": "0" * 64}
        status, _, _ = self.request(request["path"], changed, request["headers"])
        result = self.driver.call("seal-reply", id=request["id"], status=status)
        self.check("actual server refuses changed seal proof without deleting queued answers", status == 403 and not result["removed"] and result["sealed_queued"] == 1)
        request = self.driver.call("seal-upload", attempt=attempt["attempt_id"])["request"]
        changed = {**body, "answers_json": json.dumps({qid: 2})}
        status, _, _ = self.request(request["path"], changed, request["headers"])
        result = self.driver.call("seal-reply", id=request["id"], status=status)
        self.check("actual server refuses changed sealed answers without dropping queue", status == 422 and not result["removed"])
        request = self.driver.call("seal-upload", attempt=attempt["attempt_id"])["request"]
        self.check("failed delivery leaves exact upload bytes intact", request["body"] == raw_body)
        status, accepted, _ = self.send_request(request)
        self.check("actual server accepts exact Rust sealed upload", status == 200 and accepted.get("ok") and not accepted["late_sealed"] and self.locked())
        status, results, _ = self.request(f"/api/exams/{exam['id']}/results", headers=self.teacher)
        row = next(row for row in results["attempts"] if row["attempt_id"] == attempt["attempt_id"])
        self.check("actual teacher results confirm sealed answer grade and one audit event", status == 200 and row["score"] == 2 and row["receipt"] == accepted["receipt"] and sum(event["type"] == "sealed_submit" for event in row["events"]) == 1)
        self.check("lost successful response keeps queued answers until acknowledgment", self.driver.call("inspect")["sealed_queued"] == 1)
        retry = self.driver.call("seal-upload", attempt=attempt["attempt_id"])["request"]
        status, repeated, _ = self.send_request(retry)
        self.check("actual server idempotent retry returns same receipt for identical bytes", status == 200 and repeated == accepted and retry["body"] == raw_body)
        old_status, _, _ = self.send_request(old)
        old_ack = self.driver.call("seal-reply", id=old["id"], status=old_status)
        self.check("actual successful older seal acknowledgment cannot delete replacement", old_status == 200 and not old_ack["removed"] and old_ack["sealed_queued"] == 1)
        self.driver.call("clear")
        self.check("harness exam clear retains queued seal independently of active binding", self.driver.call("inspect")["sealed_queued"] == 1)
        result = self.driver.call("seal-reply", id=retry["id"], status=status)
        self.check("matching actual server acknowledgment removes only its queued copy", result["removed"] and result["sealed_queued"] == 0)
        self.driver.call("seal-reply", id=request["id"], status=200)
        self.driver.call("seal-reply", id=retry["id"], status=200, expected_error="Stale")

    def exit_flow(self):
        exam = self.create_exam("Managed invigilator exit")
        attempt = self.start(exam)
        self.bind(attempt)
        self.driver.call("lock")
        wrong = "000000" if exam["invigilator_code"] != "000000" else "111111"
        status, _, result = self.exchange("exit-code", code=wrong)
        self.check("actual wrong invigilator code preserves lock", status == 403 and result["exit"] == "wrong" and self.locked())
        status, body, result = self.exchange("exit-code", code=exam["invigilator_code"])
        self.check("actual correct invigilator response verifies nonce-bound proof", status == 200 and "proof" in body and result.get("release") == "Invigilator" and self.locked())
        self.driver.call("release")
        self.check("invigilator permit releases only simulated native lock", not self.locked())
        self.driver.call("clear")

    def moved_flow(self):
        exam = self.create_exam("Managed device move")
        attempt = self.start(exam)
        self.bind(attempt)
        self.driver.call("lock")
        status, _, _ = self.request(f"/api/exams/{exam['id']}/attempts/{attempt['attempt_id']}/release-device", {}, self.teacher)
        self.check("teacher releases device binding through actual API", status == 200)
        other_driver = shared.Driver(self.binary)
        try:
            other_driver.call("init", key=self.key, device_id="managed-other-device")
            moved = self.start(exam, driver=other_driver)
        finally:
            other_driver.stop()
        self.check("actual device move rotates session", moved["session"] != attempt["session"])
        self.tick(5_001)
        status, _, result = self.exchange("beat", server_ms=self.ts(), real_locked=True, checks="console=1,sep=1,blk=0,simulated=1")
        self.check("actual stale-session heartbeat requests signed hand-in without unlocking", status == 409 and result["check_hand_in"] and self.locked())
        status, _, result = self.exchange("hand-in")
        self.check("actual signed moved receipt grants current old-session permit", status == 200 and result.get("release") == "Moved")
        self.driver.call("release")
        self.check("moved permit releases simulation", not self.locked())

    def run(self):
        self.wait()
        self.teacher = self.login("owner")
        self.student = self.login("managed-one")
        self.other = self.login("managed-two")
        status, school, _ = self.request("/api/classes", {"name": "Managed local test class"}, self.teacher)
        self.check("teacher creates isolated class through real API", status == 201)
        self.class_id = school["id"]
        for student in [self.student, self.other]:
            status, _, _ = self.request("/api/student/classes/join", {"code": school["join_code"]}, student)
            self.check("student joins test class through real API", status == 200)
        self.driver = shared.Driver(self.binary)
        initialized = self.driver.call("init", key=self.key, device_id=self.device)
        self.check("Rust managed driver requires signed verdicts", initialized["signed_verdicts"] and initialized["lockdown"] == "simulated")
        self.hand_in_flow()
        self.sealed_flow()
        self.event_flow()
        self.exit_flow()
        self.moved_flow()
        return self.results


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--driver", type=Path, required=True)
    args = parser.parse_args()
    if shutil.disk_usage(ROOT).free < 2 * 1024 ** 3:
        raise SystemExit("fewer than 2 GiB free; managed E2E stopped")
    out = ROOT / "out"
    out.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="managed-e2e-", dir=out))
    report = {"scope": "Rust managed-session signatures and state against local copied server; native lock and platform observations simulated; Python HTTP transport; HTTPS certificate verified but native pinning not exercised", "results": {}}
    try:
        for scheme in ("http", "https"):
            fixture = ManagedFixture(args.source.resolve(), args.driver.resolve(), folder / scheme, scheme)
            try:
                report["results"][scheme] = fixture.run()
            finally:
                fixture.stop()
    finally:
        (folder / "report.json").write_text(json.dumps(report, indent=2))
        print(f"Evidence: {folder}", flush=True)


if __name__ == "__main__":
    main()
