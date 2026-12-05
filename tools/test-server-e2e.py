import importlib.util
from pathlib import Path
import unittest
from unittest.mock import Mock


spec = importlib.util.spec_from_file_location("server_e2e", Path(__file__).with_name("server-e2e.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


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
