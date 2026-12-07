import importlib.util
import hashlib
import hmac
import io
import json
from pathlib import Path
import queue
import ssl
import tempfile
from unittest.mock import patch
import unittest

spec = importlib.util.spec_from_file_location("app_server_e2e_tested", Path(__file__).with_name("app-server-e2e.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class Process:
    def __init__(self):
        self.stdin = io.StringIO()


class Fixture:
    def __init__(self):
        self.calls = []
        self.error = None

    def ts(self):
        return 1234

    def request(self, path, body, headers, method):
        if self.error:
            raise self.error
        self.calls.append((path, body, headers, method))
        return 200, {"proofs": ["authentic"], "status": "submitted"}, {"Retry-After": "7"}


def driver(answers):
    instance = module.AppDriver.__new__(module.AppDriver)
    instance.process = Process()
    instance.fixture = Fixture()
    instance.requests = []
    instance.tamper = None
    instance.toolbar = None
    instance.navigation_targets = {}
    instance.answers = queue.Queue()
    for answer in answers:
        instance.answers.put(None if answer is None else json.dumps(answer))
    return instance


def request():
    return {"kind": "http", "request": {"path": "/api/test/handin", "method": "POST", "headers": {"Authorization": "Bearer isolated-test"}, "body": "{ \"exact\": 1 }"}}


class DriverTests(unittest.TestCase):
    def test_site_declared_challenge_preserves_personal_window_and_independent_return_page(self):
        secret = bytes(range(32))
        with patch.object(module.time, "time", return_value=1800000000), patch.object(module.secrets, "token_bytes", return_value=b"n" * 16):
            challenge = module.declared_challenge("fixture-key", secret, "http://exam.example.test", "/site-exam/student_one", "/student/participation", 1799999940, 1800000600)
        prefix, payload, signature = challenge.split(".")
        self.assertEqual(prefix, "fpx1")
        document = json.loads(module.shared.unb64(payload))
        self.assertEqual(list(document), ["k", "e", "n", "t", "o", "p", "s", "b", "u"])
        self.assertEqual(document["e"], "/site-exam/student_one")
        self.assertEqual(document["p"], "/student/participation")
        self.assertEqual((document["s"], document["b"], document["u"]), (1, 1799999940, 1800000600))
        self.assertEqual(document["o"], "http://exam.example.test")
        signing_key = module.shared.derive(secret, b"fairplay-connect v2 exam challenge")
        self.assertEqual(signature, hmac.new(signing_key, ("v2-challenge\n" + payload).encode(), hashlib.sha256).hexdigest())

    def test_connect_clock_uses_actual_latest_toolbar_and_missing_evidence_fails(self):
        result = {"commands": [
            {"kind": "toolbar", "mode": "ConnectExam", "time": "10:00"},
            {"kind": "toolbar", "mode": "Site", "time": "99:59"},
            {"kind": "toolbar", "mode": "ConnectExam", "time": "40:00"},
        ]}
        self.assertEqual(module.connect_clock(result), 2400)
        with self.assertRaises(StopIteration):
            module.connect_clock({"commands": []})
        for value in ("1:60", "1:2", "-1:00", "student:00"):
            with self.assertRaises(AssertionError):
                module.connect_clock({"commands": [{"kind": "toolbar", "mode": "ConnectExam", "time": value}]})

    def test_deduplicated_toolbar_retains_observed_state_but_different_mode_replaces_it(self):
        active = driver([
            {"kind": "result", "commands": [{"kind": "toolbar", "mode": "ConnectExam", "time": "10:00"}]},
            {"kind": "result", "commands": []},
            {"kind": "result", "commands": [{"kind": "toolbar", "mode": "ConnectExam", "time": "40:00"}]},
            {"kind": "result", "commands": [{"kind": "toolbar", "mode": "Site", "time": None}]},
        ])
        first = active.call("tick")
        self.assertEqual(module.connect_clock(first), 600)
        unchanged = active.call("tick")
        self.assertEqual(unchanged["commands"], [])
        self.assertEqual(module.connect_clock(unchanged), 600)
        self.assertEqual(module.connect_clock(active.call("tick")), 2400)
        self.assertEqual(module.connect_clock(first), 600)
        with self.assertRaises(AssertionError):
            module.connect_clock(active.call("tick"))

    def test_navigation_evidence_is_retained_until_close_without_claiming_browser_completion(self):
        active = driver([
            {"kind": "result", "commands": [{"kind": "navigate", "view": 7, "url": "https://docs.python.org/"}]},
            {"kind": "result", "commands": []},
            {"kind": "result", "commands": [{"kind": "navigate", "view": 7, "url": "https://docs.python.org/3/"}]},
            {"kind": "result", "commands": [{"kind": "close", "view": 7}]},
        ])
        first = active.call("tick")
        self.assertEqual(first["navigation_targets"], {7: "https://docs.python.org/"})
        self.assertEqual(active.call("tick")["navigation_targets"], first["navigation_targets"])
        self.assertEqual(active.call("tick")["navigation_targets"], {7: "https://docs.python.org/3/"})
        self.assertEqual(active.call("tick")["navigation_targets"], {})
        self.assertEqual(first["navigation_targets"], {7: "https://docs.python.org/"})

    def test_requests_are_serviced_before_result_with_exact_body_and_response_metadata(self):
        active = driver([request(), {"kind": "result", "locked": True}])
        self.assertTrue(active.call("tick", millis=1)["locked"])
        self.assertEqual(active.fixture.calls, [("/api/test/handin", b'{ "exact": 1 }', {"Authorization": "Bearer isolated-test"}, "POST")])
        messages = [json.loads(line) for line in active.process.stdin.getvalue().splitlines()]
        self.assertEqual(messages[0]["wall_ms"], 1234)
        self.assertEqual(messages[1]["body"]["proofs"], ["authentic"])
        self.assertEqual(messages[1]["retry_after"], "7")

    def test_tampering_is_explicit_once_and_preserves_original_evidence(self):
        active = driver([request(), request(), {"kind": "result"}])
        active.tamper = "/handin"
        active.call("page")
        messages = [json.loads(line) for line in active.process.stdin.getvalue().splitlines()]
        self.assertEqual(messages[1]["body"]["proofs"], ["0" * 64])
        self.assertEqual(messages[2]["body"]["proofs"], ["authentic"])
        self.assertEqual(active.requests[0]["body"]["proofs"], ["authentic"])
        self.assertIsNone(active.tamper)

    def test_tls_failure_cannot_fall_back_or_be_counted_as_an_app_result(self):
        active = driver([request(), {"kind": "result"}])
        active.fixture.error = ssl.SSLCertVerificationError("fixture certificate rejected")
        with self.assertRaises(ssl.SSLCertVerificationError):
            active.call("tick")
        self.assertEqual(len(active.process.stdin.getvalue().splitlines()), 1)

    def test_unknown_output_and_eof_are_failures(self):
        for value in [{"kind": "unexpected"}, None]:
            with self.subTest(value=value):
                with self.assertRaises(RuntimeError):
                    driver([value]).call("inspect")

    def test_clean_checkout_creates_output_and_reports_each_fixture_failure(self):
        (module.ROOT / "out").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=module.ROOT / "out") as directory:
            root = Path(directory)
            (root / "server" / "app").mkdir(parents=True)
            (root / "server" / "tools").mkdir()
            binary = root / "driver"
            binary.write_bytes(b"fixture")
            with patch.object(module, "ROOT", root), patch.object(module, "AppFixture") as fixture, patch.object(module.sys, "addaudithook"), patch("sys.stderr", new=io.StringIO()), patch("sys.stdout", new=io.StringIO()):
                fixture.return_value.results = []
                fixture.return_value.run.side_effect = RuntimeError("fixture failed")
                with self.assertRaises(SystemExit) as caught:
                    module.main(["--source", str(root), "--driver", str(binary)])
                self.assertEqual(caught.exception.code, 1)
                self.assertEqual(fixture.return_value.stop.call_count, 2)
            report = json.loads(next((root / "out").glob("*/report.json")).read_text())
            self.assertEqual(set(report["results"]), {"http", "https"})
            self.assertTrue(all(value["error"] == "RuntimeError" and value["passed"] == 0 for value in report["results"].values()))

    def test_cleanup_failure_preserves_results_and_runs_both_transports(self):
        (module.ROOT / "out").mkdir(exist_ok=True)
        for run_error in (None, ValueError("primary failure")):
            with self.subTest(run_error=run_error), tempfile.TemporaryDirectory(dir=module.ROOT / "out") as directory:
                root = Path(directory)
                (root / "server" / "app").mkdir(parents=True)
                (root / "server" / "tools").mkdir()
                binary = root / "driver"
                binary.write_bytes(b"fixture")
                with patch.object(module, "ROOT", root), patch.object(module, "AppFixture") as fixture, patch.object(module.sys, "addaudithook"), patch("sys.stderr", new=io.StringIO()), patch("sys.stdout", new=io.StringIO()):
                    fixture.return_value.results = ["completed assertion"]
                    fixture.return_value.run.return_value = ["completed assertion"]
                    fixture.return_value.run.side_effect = run_error
                    fixture.return_value.stop.side_effect = RuntimeError("cleanup failed")
                    with self.assertRaises(SystemExit) as caught:
                        module.main(["--source", str(root), "--driver", str(binary)])
                    self.assertEqual(caught.exception.code, 1)
                    self.assertEqual(fixture.return_value.run.call_count, 2)
                    self.assertEqual(fixture.return_value.stop.call_count, 2)
                report = json.loads(next((root / "out").glob("*/report.json")).read_text())
                self.assertEqual(set(report["results"]), {"http", "https"})
                for result in report["results"].values():
                    self.assertEqual(result["passed"], 1)
                    self.assertEqual(result["cleanup_error"], "RuntimeError")
                    if run_error:
                        self.assertEqual(result["error"], "ValueError")
                    else:
                        self.assertEqual(result["assertions"], ["completed assertion"])
                        self.assertNotIn("error", result)

    def test_missing_driver_fails_before_any_fixture_starts(self):
        (module.ROOT / "out").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=module.ROOT / "out") as directory:
            source = Path(directory)
            (source / "server" / "app").mkdir(parents=True)
            (source / "server" / "tools").mkdir()
            with patch("sys.stderr", new=io.StringIO()):
                with self.assertRaises(SystemExit) as caught:
                    module.main(["--source", str(source), "--driver", str(source / "missing-driver")])
            self.assertNotEqual(caught.exception.code, 0)



if __name__ == "__main__":
    unittest.main()
