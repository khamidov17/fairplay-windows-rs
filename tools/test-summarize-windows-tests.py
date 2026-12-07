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
        self.assertIn("---- update failure stdout ---- | Running tests/windows.rs (fp_update.exe)\nupdate panic", result)
        self.assertIn("---- watchdog failure stdout ---- | Running tests/process.rs (fp_watchdog.exe)\nwatchdog panic", result)
        self.assertLessEqual(len(result.splitlines()), 210)

    def test_many_targets_and_crashes_fit_coordinator_tail(self):
        log = ""
        for target in range(80):
            log += f"Running target-{target}\n---- failure stdout ----\n"
            log += "panic details\n" * 15
            log += "error: test failed\n"
        result = module.summarize(log)
        self.assertLessEqual(len(result.splitlines()), 210)
        self.assertIn("additional failures are in the full log", result)
        self.assertIn("Running target-79\nerror: test failed", result)

    def test_all_thirty_nine_failures_fit_without_omitting_assertion_details(self):
        log = ""
        for target in range(5):
            log += f"Running target-{target}\n"
            for case in range(8 if target < 4 else 7):
                log += f"---- case-{target}-{case} stdout ----\nthread panicked at file.rs:{case}\nassertion failed\nleft: false\nright: true\nstack backtrace:\nframe\n"
        result = module.summarize(log)
        self.assertEqual(result.count("---- case-"), 39)
        self.assertEqual(result.count("left: false | right: true"), 39)
        self.assertNotIn("additional failures", result)
        self.assertLessEqual(len(result.splitlines()), 210)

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
        result = module.summarize(case * 80)
        self.assertLessEqual(len(result.splitlines()), 210)
        self.assertLessEqual(max(map(len, result.splitlines())), 1000)
        self.assertIn("24 additional failures", result)

    def test_missing_diagnostics_do_not_claim_success(self):
        self.assertIn("consult the Cargo exit status", module.summarize("running 0 tests"))

    def test_full_digest_survives_coordinator_tail_after_job_cleanup(self):
        log = ""
        for target in range(8):
            log += f"Running target-{target}\n"
            for case in range(7):
                log += f"---- case-{target}-{case} stdout ----\nthread panicked at file.rs:{case}\noriginal failure\n"
            log += "error: test failed\n"
        result = module.summarize(log)
        tail = (result + "post job cleanup\n" * 50).splitlines()[-200:]
        self.assertEqual(sum("---- case-" in line for line in tail), 56)
        self.assertIn("Windows test failure digest (full evidence: windows-tests.log)", tail)

    def test_long_panic_context_does_not_hide_native_readiness_in_capped_lines(self):
        name = "development_device_preview_proves_native_guards_runs_ten_seconds_and_cleans_up"
        log = f"Running tests/windows_smoke.rs\n---- {name} stdout ----\n"
        log += f"thread '{name}' (6200) panicked at crates\\fp-shell\\tests\\windows_smoke.rs:193:5:\n"
        log += 'child status: ExitStatus(1)\nstdout:\nstderr:\nDevelopment preview native probe readiness/health failed: Some("ready=false elapsed=10000 keyboard=true mouse=false")\n'
        summary = module.summarize(log)
        capped = "\n".join(("x" * 100 + line)[:400] for line in summary.splitlines())
        self.assertIn('ready=false elapsed=10000 keyboard=true mouse=false', capped)
        self.assertIn('windows_smoke.rs:193:5', summary)

    def test_profile_diagnostic_before_panic_survives_capture_and_line_caps(self):
        log = "Running tests/browser.rs\n---- profile_cleanup stdout ----\n"
        log += "browser progress\n" * 100
        log += "[webview] private profile Delete failed: HRESULT 0x80070005\n"
        log += "thread 'profile_cleanup' panicked at shell.rs:42:9:\nTimed out: profile wipe\n"
        summary = module.summarize(log)
        capped = "\n".join(("x" * 100 + line)[:400] for line in summary.splitlines())
        self.assertIn("private profile Delete failed: HRESULT 0x80070005", capped)
        self.assertIn("Timed out: profile wipe", capped)
        self.assertNotIn("browser progress", summary)

    def test_first_pane_failure_survives_later_cleanup_diagnostics(self):
        log = "Running tests/production_smoke.rs\n---- hidden_screen stdout ----\n"
        log += "Browser pane initialization failed: phase=external drop policy HRESULT 0x80070578\n"
        log += "Browser controller failed: phase=pane initialization HRESULT 0x80070578 parent_valid=true\n"
        for index in range(12):
            log += f"private profile cleanup failed stage={index}\n"
        log += "thread panicked at production_smoke.rs:165:5:\nengine failed\n"
        result = module.summarize(log)
        native = [line for line in result.splitlines() if line.startswith("Native:")]
        self.assertEqual(len(native), 4)
        self.assertIn("HRESULT 0x80070578", native[0])
        self.assertIn("parent_valid=true", native[1])
        self.assertIn("stage=11", native[-1])
        self.assertNotIn("stage=0", "\n".join(native))
        self.assertTrue(all(len(line) <= 300 for line in native))

    def test_navigation_handler_failure_survives_verbose_timeout_and_cleanup(self):
        log = "Running tests/browser.rs\n---- persistent_navigation stdout ----\n"
        log += "browser progress\n" * 100
        log += "Browser navigation-start handler failed: view=1 pane=2 HRESULT 0x80004005\n"
        for index in range(12):
            log += f"private profile cleanup failed stage={index}\n"
        log += "thread panicked at shell_popup_tests.rs:51:9:\nTimed out: persistent browser navigation\n"
        result = module.summarize(log)
        native = [line for line in result.splitlines() if line.startswith("Native:")]
        self.assertIn("Browser navigation-start handler failed: view=1 pane=2 HRESULT 0x80004005", native[0])
        self.assertIn("Timed out: persistent browser navigation", result)
        self.assertNotIn("browser progress", result)
        self.assertTrue(all(len(line) <= 300 for line in native))

    def test_native_diagnostics_still_fit_full_coordinator_tail(self):
        log = ""
        for target in range(8):
            log += f"Running target-{target}\n"
            for case in range(7):
                log += f"---- case-{target}-{case} stdout ----\n"
                log += "private profile Delete failed: HRESULT 0x80070005\n"
                log += "thread panicked at file.rs:1\noriginal failure\n"
            log += "error: test failed\n"
        result = module.summarize(log)
        tail = (result + "post job cleanup\n" * 50).splitlines()[-200:]
        self.assertEqual(sum("---- case-" in line for line in tail), 56)
        self.assertEqual(sum(line.startswith("Native:") for line in tail), 12)
        self.assertIn("Windows test failure digest (full evidence: windows-tests.log)", tail)


if __name__ == "__main__":
    unittest.main()
