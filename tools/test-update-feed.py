import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
import zipfile


SOURCE = Path(__file__).resolve().parents[1] / "packaging/test/make-probe-feed.py"
SPEC = importlib.util.spec_from_file_location("probe_feed", SOURCE)
FEED = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(FEED)


class ProbeFeedTests(unittest.TestCase):
    def test_feed_binds_package_size_hash_version_and_application_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = root / "app"
            app.mkdir()
            (app / "FairPlay.Shell.exe").write_bytes(b"probe executable")
            (app / "probe.json").write_text('{"version":"0.9.2"}')
            package = FEED.build(app, root / "feed", "0.9.2")
            asset = json.loads((root / "feed/releases.win.json").read_text())["Assets"][0]
            self.assertEqual(asset["FileName"], package.name)
            self.assertEqual(asset["Size"], package.stat().st_size)
            self.assertEqual(asset["SHA256"], hashlib.sha256(package.read_bytes()).hexdigest())
            self.assertEqual(asset["Type"], "Full")
            with zipfile.ZipFile(package) as archive:
                self.assertEqual(archive.read("lib/app/FairPlay.Shell.exe"), b"probe executable")
                self.assertIn(b"<version>0.9.2</version>", archive.read("FairPlay.Exam.nuspec"))
                self.assertEqual(json.loads(archive.read("lib/app/probe.json"))["version"], "0.9.2")

    def test_version_cannot_escape_fixture_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for version in ("../0.9.2", "0.9.2/other", "0.9.2<script>", ""):
                with self.assertRaises(ValueError):
                    FEED.build(root, root / "feed", version)
            self.assertFalse((root / "feed").exists())


if __name__ == "__main__":
    unittest.main()
