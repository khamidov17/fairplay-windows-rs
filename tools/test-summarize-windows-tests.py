import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "summarize_windows_tests", Path(__file__).with_name("summarize-windows-tests.py")
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class DigestTests(unittest.TestCase):
    def test_failures_from_each_target_survive_later_successes(self):
        log = """Running unittests src/lib.rs (fp_shell.exe)
failures:
---- shell::first stdout ----
thread 'shell::first' panicked at shell.rs:10
assertion left == right
failures:
    shell::first
test result: FAILED. 1 passed; 1 failed
Running tests/windows.rs (fp_update.exe)
failures:
---- update::second stdout ----
thread 'update::second' panicked at update.rs:20
permission denied
failures:
    update::second
test result: FAILED. 0 passed; 1 failed
""" + "test passed\n" * 500
        result = module.summarize(log)
        for expected in ("fp_shell.exe", "fp_update.exe", "shell.rs:10", "update.rs:20", "permission denied"):
            self.assertIn(expected, result)
        self.assertNotIn("test passed", result)

    def test_each_target_gets_details_before_one_target_gets_more_failures(self):
        log = "Running unittests src/lib.rs (fp_shell.exe)\n"
        log += "---- shell failure stdout ----\nshell panic\n" * 13
        log += "Running tests/windows.rs (fp_update.exe)\n"
        log += "---- update failure stdout ----\nupdate panic\n"
        log += "Running tests/process.rs (fp_watchdog.exe)\n"
        log += "---- watchdog failure stdout ----\nwatchdog panic\n"
        result = module.summarize(log)
        self.assertIn("fp_update.exe)\n---- update failure stdout ----\nupdate panic", result)
        self.assertIn("fp_watchdog.exe)\n---- watchdog failure stdout ----\nwatchdog panic", result)
        self.assertLessEqual(len(result.splitlines()), 210)

    def test_many_targets_and_crashes_fit_coordinator_tail(self):
        log = ""
        for target in range(40):
            log += f"Running target-{target}\n---- failure stdout ----\n"
            log += "panic details\n" * 15
            log += "error: test failed\n"
        result = module.summarize(log)
        self.assertLessEqual(len(result.splitlines()), 210)
        self.assertIn("additional failures are in the full log", result)
        self.assertIn("Running target-39\nerror: test failed", result)

    def test_crash_without_libtest_summary_is_retained(self):
        result = module.summarize("error: test failed, to rerun pass `-p fp-shell --lib`\nprocess didn't exit successfully: shell.exe (exit code: 0xc0000005)")
        self.assertIn("0xc0000005", result)
        self.assertIn("-p fp-shell", result)

    def test_panic_after_verbose_captured_output_is_retained(self):
        log = "Running tests/windows.rs (fp_shell.exe)\n---- browser stdout ----\n"
        log += "browser initialization progress\n" * 100
        log += "thread 'browser' panicked at pane.rs:42:9:\nassertion `left == right` failed\n  left: false\n right: true\n"
        log += "stack backtrace:\n" + "stack frame\n" * 100
        result = module.summarize(log)
        for expected in ("pane.rs:42:9", "left: false", "right: true"):
            self.assertIn(expected, result)
        self.assertNotIn("browser initialization progress", result)
        self.assertLessEqual(len(result.splitlines()), 210)

    def test_first_panic_survives_secondary_cleanup_panic(self):
        log = "---- browser stdout ----\nthread 'browser' panicked at pane.rs:42:9:\noriginal failure\n"
        log += "stack frame\n" * 20
        log += "thread 'browser' panicked at cleanup.rs:100:9:\nsecondary failure\n"
        result = module.summarize(log)
        self.assertIn("pane.rs:42:9", result)
        self.assertIn("original failure", result)
        self.assertNotIn("secondary failure", result)

    def test_ansi_is_removed(self):
        self.assertIn("error: failed", module.summarize("\x1b[31merror:\x1b[0m failed"))
        self.assertNotIn("\x1b", module.summarize("\x1b[31merror:\x1b[0m failed"))

    def test_diagnostics_are_bounded(self):
        case = "---- failure stdout ----\n" + ("x" * 2000 + "\n") * 100
        result = module.summarize(case * 20)
        self.assertLessEqual(len(result.splitlines()), 210)
        self.assertLessEqual(max(map(len, result.splitlines())), 1000)
        self.assertIn("8 additional failures", result)

    def test_missing_diagnostics_do_not_claim_success(self):
        self.assertIn("consult the Cargo exit status", module.summarize("running 0 tests"))


if __name__ == "__main__":
    unittest.main()
