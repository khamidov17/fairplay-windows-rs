import importlib.util
import io
from pathlib import Path
import struct
import re
import unittest
import zipfile

SPEC = importlib.util.spec_from_file_location("pe_imports", Path(__file__).with_name("pe-imports.py"))
AUDIT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AUDIT)


def image(normal="kernel32.dll", delayed=None, delay_va=False, managed=False):
    data = bytearray(0x1200)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HH", data, 0x84, 0x8664, 1)
    struct.pack_into("<H", data, 0x94, 240)
    optional = 0x98
    struct.pack_into("<H", data, optional, 0x20B)
    struct.pack_into("<Q", data, optional + 24, 0x10000000)
    struct.pack_into("<I", data, optional + 60, 0x200)
    struct.pack_into("<I", data, optional + 108, 16)
    section = optional + 240
    data[section:section + 8] = b".idata\0\0"
    struct.pack_into("<IIII", data, section + 8, 0x1000, 0x1000, 0x1000, 0x200)
    if normal:
        struct.pack_into("<II", data, optional + 112 + 8, 0x1000, 40)
        struct.pack_into("<IIIII", data, 0x200, 0x1500, 0, 0, 0x1300, 0x1500)
        name = normal.encode("ascii") + b"\0"
        data[0x500:0x500 + len(name)] = name
    if delayed:
        struct.pack_into("<II", data, optional + 112 + 13 * 8, 0x1080, 64)
        struct.pack_into("<II", data, 0x280, 0 if delay_va else 1, 0x10001400 if delay_va else 0x1400)
        name = delayed.encode("ascii") + b"\0"
        data[0x600:0x600 + len(name)] = name
    if managed:
        struct.pack_into("<II", data, optional + 112 + 14 * 8, 0x1200, 72)
    return data


class ImportAuditTests(unittest.TestCase):
    def test_system_imports_and_appended_installer_payload(self):
        data = image("KERNEL32.dll", "api-ms-win-core-file-l1-2-0.dll")
        data.extend(b"PK installer payload")
        self.assertEqual(AUDIT.inspect(data), {
            "normal_imports": ["kernel32.dll"],
            "delay_imports": ["api-ms-win-core-file-l1-2-0.dll"],
            "clr_directory": False,
        })

    def test_windows_ucrt_is_an_os_component(self):
        self.assertEqual(AUDIT.inspect(image("ucrtbase.dll", "msvcp_win.dll"))["normal_imports"], ["ucrtbase.dll"])

    def test_redistributables_and_managed_loaders_are_refused_in_both_tables(self):
        for name in ["VCRUNTIME140.dll", "vcruntime140_1.dll", "msvcp140.dll", "concrt140.dll", "msvcr120.dll", "vcomp140.dll", "ucrtbased.dll", "WebView2Loader.dll", "mscoree.dll", "coreclr.dll", "hostfxr.dll", "wpfgfx_v0400.dll", "PresentationFramework.dll", "WindowsBase.dll"]:
            with self.subTest(name=name):
                with self.assertRaisesRegex(AUDIT.InvalidImage, "undeclared runtime"):
                    AUDIT.inspect(image(name))
                with self.assertRaisesRegex(AUDIT.InvalidImage, "undeclared runtime"):
                    AUDIT.inspect(image(delayed=name))

    def test_bundled_runtime_names_are_rejected_without_known_imports(self):
        for name in ["coreclr.dll", "nested/hostfxr.dll", "nested\\WebView2Loader.dll", "VCRUNTIME140.dll"]:
            with self.subTest(name=name):
                with self.assertRaisesRegex(AUDIT.InvalidImage, "packaged runtime library"):
                    AUDIT.inspect_named(image(), name)
        self.assertEqual(AUDIT.inspect_named(image(), "FairPlay.Shell.exe")["normal_imports"], ["kernel32.dll"])

    def test_clr_directory_is_refused_without_known_imports(self):
        with self.assertRaisesRegex(AUDIT.InvalidImage, "managed CLR"):
            AUDIT.inspect(image(managed=True))

    def test_legacy_delay_va_is_resolved(self):
        self.assertEqual(AUDIT.inspect(image(delayed="USER32.dll", delay_va=True))["delay_imports"], ["user32.dll"])
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(image(delayed="vcruntime140.dll", delay_va=True))

    def test_missing_import_terminator_is_refused(self):
        data = image()
        struct.pack_into("<I", data, 0x98 + 112 + 8 + 4, 20)
        with self.assertRaisesRegex(AUDIT.InvalidImage, "unterminated import table"):
            AUDIT.inspect(data)

    def test_unmapped_name_and_truncated_section_are_refused(self):
        data = image()
        struct.pack_into("<I", data, 0x20C, 0x2000)
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(data)
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(image()[:-1])

    def test_bad_delay_attributes_and_address_are_refused(self):
        data = image(delayed="user32.dll")
        struct.pack_into("<I", data, 0x280, 2)
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(data)
        struct.pack_into("<I", data, 0x280, 0)
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(data)

    def test_name_is_bounded_and_cannot_reference_a_path(self):
        for name in ["../kernel32.dll", "kernel32.dll ", "A" * 257 + ".dll"]:
            with self.subTest(name=name):
                with self.assertRaises(AUDIT.InvalidImage):
                    AUDIT.inspect(image(name))
        data = image()
        data[0x500:0x605] = b"A" * 261
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(data)

    def test_overlapping_sections_are_refused(self):
        data = image()
        struct.pack_into("<H", data, 0x86, 2)
        second = 0x98 + 240 + 40
        struct.pack_into("<IIII", data, second + 8, 0x100, 0x1080, 0x100, 0x1100)
        with self.assertRaisesRegex(AUDIT.InvalidImage, "overlapping virtual"):
            AUDIT.inspect(data)

    def test_every_packaged_executable_is_audited_without_extraction(self):
        def package(entries):
            output = io.BytesIO()
            with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:
                for name, data in entries:
                    archive.writestr(name, data)
            output.seek(0)
            return zipfile.ZipFile(output)
        with package([("lib/app/FairPlay.Shell.exe", image()), ("lib/app/app-assets/test.js", b"asset")]) as archive:
            reports = AUDIT.inspect_archive(archive, "fixture.nupkg")
            self.assertEqual(len(reports), 1)
            self.assertEqual(reports[0]["file"], "fixture.nupkg!lib/app/FairPlay.Shell.exe")
        with package([("app.exe", image()), ("hidden.dll", image(delayed="vcruntime140.dll"))]) as archive:
            with self.assertRaisesRegex(AUDIT.InvalidImage, "undeclared runtime"):
                AUDIT.inspect_archive(archive, "fixture.zip")
        for name in ["coreclr.dll", "lib/app/coreclr.dll"]:
            with self.subTest(name=name):
                with package([("app.exe", image()), (name, image())]) as archive:
                    with self.assertRaisesRegex(AUDIT.InvalidImage, "packaged runtime library"):
                        AUDIT.inspect_archive(archive, "fixture.zip")
        with package([("readme.txt", b"nothing executable")]) as archive:
            with self.assertRaisesRegex(AUDIT.InvalidImage, "no native executable"):
                AUDIT.inspect_archive(archive, "fixture.zip")

    def test_wrong_architecture_names_direct_image_and_archive_member(self):
        data = image()
        struct.pack_into("<H", data, 0x84, 0x14C)
        with self.assertRaisesRegex(AUDIT.InvalidImage, r"FairPlay.Setup.exe: expected an x64 PE image"):
            AUDIT.inspect_named(data, "FairPlay.Setup.exe")
        output = io.BytesIO()
        with zipfile.ZipFile(output, "w") as archive:
            archive.writestr("lib/app/FairPlay.Shell.exe", image())
            archive.writestr("lib/app/Update.exe", data)
        output.seek(0)
        with zipfile.ZipFile(output) as archive:
            with self.assertRaisesRegex(AUDIT.InvalidImage, r"fixture.nupkg!lib/app/Update.exe: expected an x64 PE image"):
                AUDIT.inspect_archive(archive, "fixture.nupkg")

    def test_velopack_runtime_matches_the_strict_x64_audit(self):
        script = Path(__file__).with_name("build.ps1").read_text(encoding="utf-8")
        calls = re.findall(r"(?m)^\s*vpk pack .*?(?=\n\s*})", script, flags=re.DOTALL)
        self.assertEqual(len(calls), 1)
        self.assertRegex(calls[0], r"--runtime\s+win-x64(?:\s|$)")
        self.assertIn('$Target -ne "x86_64-pc-windows-msvc"', script)

    def test_header_and_directory_bounds_are_refused(self):
        for offset, value in [(0x3C, 0xFFFFFFFF), (0x98 + 108, 17), (0x98 + 60, 0xFFFFFFFF)]:
            data = image()
            struct.pack_into("<I", data, offset, value)
            with self.assertRaises(AUDIT.InvalidImage):
                AUDIT.inspect(data)
        data = image()
        struct.pack_into("<I", data, 0x98 + 112 + 8 + 4, 0)
        with self.assertRaises(AUDIT.InvalidImage):
            AUDIT.inspect(data)


if __name__ == "__main__":
    unittest.main()
