import argparse
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import types
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("all_flows", TOOLS / "e2e-all.py")
ALL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ALL)


class Inputs(unittest.TestCase):
    def test_only_unique_exact_http_and_https_schemes_are_accepted(self):
        self.assertEqual(ALL.schemes("http,https"), ["http", "https"])
        self.assertEqual(ALL.schemes("https"), ["https"])
        for value in ("", "http,", "https,http,http", "http,http", "HTTP", " http", "file", "ftp", "../../source", "/tmp/source", "http://evil.example"):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                ALL.schemes(value)

    def test_profile_names_cannot_escape_paths_and_debug_builds_dev(self):
        self.assertEqual(ALL.profile("debug"), "dev")
        self.assertEqual(ALL.profile("dist"), "dist")
        for value in ("", "../release", "debug/extra", "/tmp/build", "--release", "x" * 65):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                ALL.profile(value)

    def test_build_command_uses_supplied_toolchain_target_and_profile(self):
        with mock.patch.dict(os.environ, {"CARGO_HOME": "/supplied toolchain"}, clear=True):
            command = ALL.build_command(Path("/repo/custom target"), "dist")
        executable = "cargo.exe" if ALL.sys.platform == "win32" else "cargo"
        self.assertEqual(command[0], str(Path("/supplied toolchain/bin") / executable))
        self.assertEqual(command[-4:], ["--profile", "dist", "--target-dir", str(Path("/repo/custom target"))])
        self.assertIn("--locked", command)
        with mock.patch.dict(os.environ, {"CARGO": "/explicit cargo"}, clear=True):
            self.assertEqual(ALL.build_command(Path("target"), "dev")[0], "/explicit cargo")

    def test_loopback_audit_refuses_remote_bind_connect_and_dns(self):
        audit = ALL.load("all_flows_loopback_test", "local-server.py")
        for event, args in (
            ("socket.bind", (object(), ("0.0.0.0", 80))),
            ("socket.connect", (object(), ("192.0.2.1", 80))),
            ("socket.sendto", (object(), ("192.0.2.1", 80))),
            ("socket.getaddrinfo", ("example.com", 443)),
        ):
            with self.subTest(event=event), self.assertRaises(PermissionError):
                audit.loopback_only(event, args)
        audit.loopback_only("socket.bind", (object(), ("127.0.0.1", 0)))
        audit.loopback_only("socket.connect", (object(), ("::1", 123)))
        audit.loopback_only("socket.getaddrinfo", ("localhost", 123))


class Orchestration(unittest.TestCase):
    def setUp(self):
        evidence = TOOLS.parent / "out"
        evidence.mkdir(exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(prefix="e2e-all-unit-", dir=evidence)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        (self.source / "server/app").mkdir(parents=True)
        (self.source / "server/tools").mkdir()
        self.original = self.source / "server/app/main.py"
        self.original.write_bytes(b"SOURCE MUST REMAIN UNCHANGED\n")
        self.target = self.root / "target"
        self.driver_files("debug")
        self.calls = []
        self.fail_run = False
        self.fail_stop = False
        self.interrupt = False
        owner = self

        class Oj:
            def start_serving(self):
                owner.calls.append(("oj-start",))

            def stop(self):
                owner.calls.append(("oj-stop",))

        class Fixture:
            def __init__(self, source, binary, folder, scheme, *rest):
                self.kind = "flows" if rest else "managed"
                self.folder = folder
                folder.mkdir()
                owner.calls.append(("construct", self.kind, source, binary, folder, scheme))

            def run(self):
                owner.calls.append(("run", self.kind))
                (self.folder / "result.txt").write_text("local fixture")
                if self.kind == "flows":
                    if owner.interrupt:
                        raise KeyboardInterrupt()
                    if owner.fail_run:
                        raise RuntimeError("deliberate flow failure")
                return ["one", "two"]

            def stop(self):
                owner.calls.append(("stop", self.kind))
                if self.kind == "flows" and owner.fail_stop:
                    raise RuntimeError("deliberate stop failure")

        def app_files(folder):
            folder.mkdir()
            (folder / "fixture.nupkg").write_bytes(b"fixture")
            return "abc", b"fixture"

        fake = types.SimpleNamespace(FakeOj=Oj)
        self.modules = {
            "local-server.py": types.SimpleNamespace(loopback_only=lambda *_: None),
            "e2e_flows.py": types.SimpleNamespace(FlowFixture=Fixture, build_app_files=app_files, fake=fake),
            "managed-server-e2e.py": types.SimpleNamespace(ManagedFixture=Fixture),
        }
        self.patches = contextlib.ExitStack()
        self.patches.enter_context(mock.patch.object(ALL, "ROOT", self.root))
        self.loader = self.patches.enter_context(mock.patch.object(ALL, "load", side_effect=lambda _, filename: self.modules[filename]))
        self.hooks = self.patches.enter_context(mock.patch.object(ALL.sys, "addaudithook"))
        self.builder = self.patches.enter_context(mock.patch.object(ALL.subprocess, "run"))
        self.disk = self.patches.enter_context(mock.patch.object(ALL.shutil, "disk_usage", return_value=types.SimpleNamespace(free=4 * 1024 ** 3)))
        self.patches.enter_context(mock.patch.object(ALL, "server_keys", return_value={}))
        self.patches.enter_context(mock.patch.dict(os.environ, {}, clear=True))
        self.patches.enter_context(contextlib.redirect_stdout(io.StringIO()))
        self.patches.enter_context(contextlib.redirect_stderr(io.StringIO()))

    def tearDown(self):
        self.patches.close()
        self.temporary.cleanup()

    def driver_files(self, profile):
        directory = self.target / profile
        directory.mkdir(parents=True, exist_ok=True)
        suffix = ".exe" if ALL.sys.platform == "win32" else ""
        for name in ("fp-harness", "connect-driver", "managed-driver", "flow-driver"):
            (directory / (name + suffix)).write_bytes(b"driver")

    def run_main(self, *extra):
        return ALL.main(["--source", str(self.source), "--no-build", *extra])

    def report(self):
        return json.loads(next((self.root / "out").glob("e2e-all-*/report.json")).read_text())

    def test_both_schemes_stop_every_resource_preserve_source_and_report_real_counts(self):
        self.assertEqual(self.run_main(), 0)
        self.assertEqual(self.report()["results"], {"http": {"flows": 2, "managed": 2}, "https": {"flows": 2, "managed": 2}})
        self.assertEqual(self.calls.count(("oj-start",)), 2)
        self.assertEqual(self.calls.count(("oj-stop",)), 2)
        self.assertEqual(self.calls.count(("stop", "flows")), 2)
        self.assertEqual(self.calls.count(("stop", "managed")), 2)
        self.assertEqual(self.original.read_bytes(), b"SOURCE MUST REMAIN UNCHANGED\n")
        for call in self.calls:
            if call[0] == "construct":
                self.assertEqual(call[2], self.source)
                self.assertTrue(call[4].is_relative_to(self.root / "out"))
        self.assertEqual(self.hooks.call_count, 2)
        self.builder.assert_not_called()

    def test_custom_profile_and_target_are_both_used_for_build_and_driver_paths(self):
        self.target = self.root / "custom target"
        self.driver_files("dist")
        self.assertEqual(ALL.main(["--source", str(self.source), "--target-dir", str(self.target), "--profile", "dist", "--schemes", "http"]), 0)
        command = self.builder.call_args.args[0]
        self.assertEqual(command[-4:], ["--profile", "dist", "--target-dir", str(self.target)])
        for call in self.calls:
            if call[0] == "construct":
                self.assertTrue(call[3].is_relative_to(self.target / "dist"))

    def test_invalid_scheme_rejected_before_build_load_or_filesystem_evidence(self):
        with self.assertRaises(SystemExit):
            self.run_main("--schemes", "../../source")
        self.builder.assert_not_called()
        self.loader.assert_not_called()
        self.disk.assert_not_called()
        self.assertFalse((self.root / "out").exists())

    def test_outside_target_and_source_overlap_are_rejected_before_build(self):
        for target in (self.root.parent / "outside", self.source / "target"):
            with self.subTest(target=target), self.assertRaises(SystemExit):
                self.run_main("--target-dir", str(target))
        self.builder.assert_not_called()
        self.loader.assert_not_called()

    def test_low_disk_and_missing_driver_stop_before_starting_services(self):
        self.disk.return_value.free = 2 * 1024 ** 3 - 1
        with self.assertRaises(SystemExit):
            self.run_main()
        self.disk.return_value.free = 4 * 1024 ** 3
        next((self.target / "debug").glob("flow-driver*")).unlink()
        with self.assertRaises(SystemExit):
            self.run_main()
        self.loader.assert_not_called()
        self.assertEqual(self.calls, [])

    def test_run_failure_is_recorded_and_managed_flow_still_runs(self):
        self.fail_run = True
        self.assertEqual(self.run_main("--schemes", "http"), 1)
        self.assertIn("deliberate flow failure", self.report()["results"]["http"]["flows"])
        self.assertEqual(self.report()["results"]["http"]["managed"], 2)
        self.assertIn(("oj-stop",), self.calls)
        self.assertIn(("stop", "flows"), self.calls)

    def test_cleanup_failure_still_stops_oj_and_is_not_reported_as_success(self):
        self.fail_stop = True
        self.assertEqual(self.run_main("--schemes", "http"), 1)
        self.assertIn("cleanup RuntimeError", self.report()["results"]["http"]["flows"])
        self.assertIn(("oj-stop",), self.calls)
        self.assertIn(("run", "managed"), self.calls)

    def test_interrupt_is_not_swallowed_and_still_closes_resources_and_writes_report(self):
        self.interrupt = True
        with self.assertRaises(KeyboardInterrupt):
            self.run_main("--schemes", "http")
        self.assertIn(("oj-stop",), self.calls)
        self.assertIn(("stop", "flows"), self.calls)
        self.assertNotIn(("run", "managed"), self.calls)
        self.assertIn("http", self.report()["results"])

    def test_source_guard_refuses_modification_but_allows_reads_and_fixture_outputs(self):
        guard = ALL.source_guard(self.source)
        guard("open", (str(self.original), "r", os.O_RDONLY))
        guard("open", (str(self.root / "out/file"), "w", os.O_WRONLY))
        for event, args in (
            ("open", (str(self.original), "r+", os.O_RDWR)),
            ("open", (str(self.original), None, os.O_TRUNC)),
            ("os.remove", (str(self.original), -1)),
            ("os.mkdir", (str(self.source / "new"), 0o700, -1)),
            ("os.rename", (str(self.root / "other"), str(self.original), -1, -1)),
            ("os.link", (str(self.original), str(self.root / "other"), -1, -1)),
            ("os.symlink", (str(self.root / "other"), str(self.original), -1)),
        ):
            with self.subTest(event=event), self.assertRaises(PermissionError):
                guard(event, args)


if __name__ == "__main__":
    unittest.main()
