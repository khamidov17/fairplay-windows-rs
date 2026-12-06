import hashlib
import json
from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets" / "app-assets"


class AssetCheckoutTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = json.loads((ASSETS / "manifest.json").read_bytes())

    def test_working_asset_bytes_match_manifest(self):
        expected = self.manifest["files"]
        actual = {
            path.relative_to(ASSETS).as_posix()
            for path in ASSETS.rglob("*")
            if path.is_file() and path.relative_to(ASSETS).as_posix() != "manifest.json"
        }
        self.assertEqual(set(expected), actual)
        for name, digest in expected.items():
            with self.subTest(asset=name):
                self.assertEqual(hashlib.sha256((ASSETS / name).read_bytes()).hexdigest(), digest)

    def test_windows_git_checkout_preserves_manifest_and_assets(self):
        expected = dict(self.manifest["files"])
        expected["manifest.json"] = hashlib.sha256((ASSETS / "manifest.json").read_bytes()).hexdigest()
        for name, digest in expected.items():
            with self.subTest(asset=name):
                relative = "assets/app-assets/" + name
                result = subprocess.run(
                    ["git", "-c", "core.autocrlf=true", "cat-file", "--filters", "--path=" + relative, "HEAD:" + relative],
                    cwd=ROOT,
                    capture_output=True,
                    check=True,
                )
                self.assertEqual(hashlib.sha256(result.stdout).hexdigest(), digest)

    def test_line_ending_conversion_is_not_treated_as_valid(self):
        name = "pdfjs/cmaps/LICENSE"
        data = (ASSETS / name).read_bytes()
        self.assertNotIn(b"\r\n", data)
        converted = data.replace(b"\n", b"\r\n")
        self.assertNotEqual(hashlib.sha256(converted).hexdigest(), self.manifest["files"][name])


if __name__ == "__main__":
    unittest.main()
