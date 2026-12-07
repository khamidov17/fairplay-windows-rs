import importlib.util
from pathlib import Path
import unittest
from unittest.mock import Mock, patch
import subprocess
import sys


spec = importlib.util.spec_from_file_location("server_e2e", Path(__file__).with_name("server-e2e.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class DriverCleanupTests(unittest.TestCase):
    def driver(self):
        driver = module.Driver.__new__(module.Driver)
        driver.process = Mock()
        driver.reader = Mock()
        driver.reader.is_alive.return_value = False
        return driver

    def test_stdin_close_failure_still_reaps_child_joins_reader_and_closes_output(self):
        driver = self.driver()
        driver.process.stdin.close.side_effect = BrokenPipeError("closed input")
        with self.assertRaises(BrokenPipeError):
            driver.stop()
        driver.process.wait.assert_called_once_with(timeout=3)
        driver.process.kill.assert_not_called()
        driver.reader.join.assert_called_once_with(timeout=1)
        driver.process.stdout.close.assert_called_once_with()

    def test_timeout_kills_and_reaps_even_after_stdin_close_failure(self):
        driver = self.driver()
        driver.process.stdin.close.side_effect = BrokenPipeError("closed input")
        driver.process.wait.side_effect = [subprocess.TimeoutExpired("fixture", 3), 0]
        with self.assertRaises(BrokenPipeError):
            driver.stop()
        driver.process.kill.assert_called_once_with()
        self.assertEqual(driver.process.wait.call_count, 2)
        driver.reader.join.assert_called_once_with(timeout=1)
        driver.process.stdout.close.assert_called_once_with()

    def test_failed_kill_still_waits_and_live_reader_is_not_closed_blockingly(self):
        driver = self.driver()
        driver.process.wait.side_effect = [subprocess.TimeoutExpired("fixture", 3), subprocess.TimeoutExpired("fixture", 3)]
        driver.process.kill.side_effect = OSError("kill refused")
        driver.reader.is_alive.return_value = True
        with self.assertRaisesRegex(OSError, "kill refused") as caught:
            driver.stop()
        self.assertEqual(caught.exception.__notes__, ["additional driver cleanup failure: TimeoutExpired", "additional driver cleanup failure: RuntimeError"])
        self.assertEqual(driver.process.wait.call_count, 2)
        driver.reader.join.assert_called_once_with(timeout=1)
        driver.process.stdout.close.assert_not_called()

    def test_live_reader_is_cleanup_failure_even_after_process_exit(self):
        driver = self.driver()
        driver.reader.is_alive.return_value = True
        with self.assertRaisesRegex(RuntimeError, "reader did not stop"):
            driver.stop()
        driver.process.stdout.close.assert_not_called()

    def test_real_child_is_reaped_after_input_close_reports_failure(self):
        popen = subprocess.Popen
        def launch(*args, **kwargs):
            return popen([sys.executable, "-u", "-c", "import sys; sys.stdin.read(); print('finished', flush=True)"], **kwargs)
        with patch.object(module.subprocess, "Popen", side_effect=launch):
            driver = module.Driver("fixture")
        original = driver.process.stdin
        def close():
            original.close()
            raise BrokenPipeError("reported after close")
        driver.process.stdin = Mock()
        driver.process.stdin.close.side_effect = close
        try:
            with self.assertRaises(BrokenPipeError):
                driver.stop()
            self.assertEqual(driver.process.poll(), 0)
            self.assertFalse(driver.reader.is_alive())
            self.assertTrue(driver.process.stdout.closed)
        finally:
            if driver.process.poll() is None:
                driver.process.kill()
                driver.process.wait(timeout=3)
            original.close()
            driver.reader.join(timeout=1)
            if not driver.reader.is_alive():
                driver.process.stdout.close()


class FixtureCleanupTests(unittest.TestCase):
    def test_driver_cleanup_failure_still_terminates_server_and_closes_log(self):
        fixture = module.Fixture.__new__(module.Fixture)
        fixture.driver = Mock()
        fixture.driver.stop.side_effect = OSError("simulated broken pipe")
        fixture.process = Mock()
        fixture.process.poll.return_value = None
        fixture.log = Mock()
        with self.assertRaises(OSError):
            fixture.stop()
        fixture.process.terminate.assert_called_once_with()
        fixture.process.wait.assert_called_once_with(timeout=8)
        fixture.log.close.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
