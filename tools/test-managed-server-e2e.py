import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("managed_fixture_tests", Path(__file__).with_name("managed-server-e2e.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class ManagedFixtureInputTests(unittest.TestCase):
    def test_bad_students_are_refused_before_files_or_processes_are_created(self):
        invalid = [None, "student", 7, ["owner"], ["OWNER"], ["one", "ONE"], [""], ["ab"],
            ["x" * 33], ["élève"], ["a:b"], ["a;b"], ["bad\nname"], ["a/b"], ["a\\b"],
            [None], [True], [str(i).zfill(3) for i in range(17)]]
        with tempfile.TemporaryDirectory(dir=ROOT) as temporary:
            for index, students in enumerate(invalid):
                folder = Path(temporary) / str(index)
                with self.subTest(index=index):
                    with patch.object(module.shared.subprocess, "Popen") as spawn:
                        with self.assertRaises(ValueError):
                            module.shared.Fixture(Path("not-read"), Path("not-run"), folder, "http", students=students)
                        spawn.assert_not_called()
                    self.assertFalse(folder.exists())


if __name__ == "__main__":
    unittest.main()
