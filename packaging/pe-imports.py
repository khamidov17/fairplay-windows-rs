import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import sys
import zipfile

MAX_IMAGE_BYTES = 64 * 1024 * 1024


class InvalidImage(ValueError):
    pass


def forbidden_import(name):
    name = name.lower()
    if name == "msvcp_win.dll":
        return False
    return bool(
        re.fullmatch(r"(?:vcruntime|msvcp|concrt|vcomp|vcamp)[a-z0-9_]*\.dll", name)
        or re.fullmatch(r"msvcr[0-9]+d?\.dll", name)
        or re.fullmatch(r"(?:wpfgfx|penimc)[a-z0-9_]*\.dll", name)
        or name.startswith("presentation") and name.endswith(".dll")
        or name in {
            "webview2loader.dll", "ucrtbased.dll", "mscoree.dll", "mscoreei.dll",
            "clr.dll", "coreclr.dll", "hostfxr.dll", "hostpolicy.dll", "mscorwks.dll",
            "mscorjit.dll", "clrjit.dll", "mscorlib.dll", "windowsbase.dll",
            "system.xaml.dll", "reachframework.dll",
        }
    )


class Image:
    def __init__(self, data):
        self.data = data
        if len(data) > MAX_IMAGE_BYTES or self.bytes(0, 2) != b"MZ":
            raise InvalidImage("invalid or oversized DOS image")
        pe = self.u32(0x3C)
        if self.bytes(pe, 4) != b"PE\0\0" or self.u16(pe + 4) != 0x8664:
            raise InvalidImage("expected an x64 PE image")
        sections = self.u16(pe + 6)
        optional_size = self.u16(pe + 20)
        optional = pe + 24
        self.bytes(optional, optional_size)
        if not 1 <= sections <= 96 or optional_size < 112 or self.u16(optional) != 0x20B:
            raise InvalidImage("invalid PE32+ headers")
        self.image_base = self.u64(optional + 24)
        self.header_size = self.u32(optional + 60)
        if self.header_size < optional + optional_size + sections * 40 or self.header_size > len(data):
            raise InvalidImage("invalid PE header extent")
        directory_count = self.u32(optional + 108)
        if directory_count > 16 or 112 + directory_count * 8 > optional_size:
            raise InvalidImage("invalid data directory extent")
        self.directories = [struct.unpack("<II", self.bytes(optional + 112 + n * 8, 8)) for n in range(directory_count)]
        self.sections = []
        for index in range(sections):
            offset = optional + optional_size + index * 40
            virtual_size, address, raw_size, raw = struct.unpack("<IIII", self.bytes(offset + 8, 16))
            extent = max(virtual_size, raw_size)
            if address < self.header_size or address + extent > 1 << 32:
                raise InvalidImage("invalid section address extent")
            if raw_size:
                if raw < self.header_size:
                    raise InvalidImage("section raw bytes overlap headers")
                self.bytes(raw, raw_size)
            for other_address, other_extent, other_raw, other_size in self.sections:
                if extent and other_extent and address < other_address + other_extent and other_address < address + extent:
                    raise InvalidImage("overlapping virtual sections")
                if raw_size and other_size and raw < other_raw + other_size and other_raw < raw + raw_size:
                    raise InvalidImage("overlapping raw sections")
            self.sections.append((address, extent, raw, raw_size))

    def bytes(self, offset, size):
        if offset < 0 or size < 0 or offset > len(self.data) or size > len(self.data) - offset:
            raise InvalidImage("truncated PE data")
        return self.data[offset:offset + size]

    def u16(self, offset):
        return struct.unpack("<H", self.bytes(offset, 2))[0]

    def u32(self, offset):
        return struct.unpack("<I", self.bytes(offset, 4))[0]

    def u64(self, offset):
        return struct.unpack("<Q", self.bytes(offset, 8))[0]

    def map_rva(self, address, size):
        if address < self.header_size and size <= self.header_size - address:
            return address, self.header_size - address
        for virtual, _, raw, raw_size in self.sections:
            delta = address - virtual
            if 0 <= delta < raw_size and size <= raw_size - delta:
                return raw + delta, raw_size - delta
        raise InvalidImage("RVA does not identify file-backed bytes")

    def directory(self, index):
        if index >= len(self.directories):
            return None
        address, size = self.directories[index]
        if address == size == 0:
            return None
        if not address or not size:
            raise InvalidImage("incomplete PE directory")
        return self.map_rva(address, size)[0], size

    def name(self, address):
        offset, remaining = self.map_rva(address, 1)
        raw = self.bytes(offset, min(remaining, 261))
        end = raw.find(b"\0")
        if not 0 < end <= 260:
            raise InvalidImage("unterminated or empty import name")
        try:
            name = raw[:end].decode("ascii")
        except UnicodeDecodeError as error:
            raise InvalidImage("non-ASCII import name") from error
        if not re.fullmatch(r"[A-Za-z0-9_.-]+\.dll", name, re.IGNORECASE):
            raise InvalidImage("invalid import library name")
        return name.lower()

    def imports(self, index, width):
        directory = self.directory(index)
        if directory is None:
            return []
        offset, size = directory
        if size < width or size // width > 4096:
            raise InvalidImage("invalid import table size")
        names = set()
        for position in range(0, size - width + 1, width):
            descriptor = self.bytes(offset + position, width)
            if not any(descriptor):
                return sorted(names)
            fields = struct.unpack("<" + "I" * (width // 4), descriptor)
            if index == 1:
                address = fields[3]
            else:
                attributes, address = fields[:2]
                if attributes not in (0, 1):
                    raise InvalidImage("unsupported delay import attributes")
                if attributes == 0:
                    if address < self.image_base:
                        raise InvalidImage("invalid delay import virtual address")
                    address -= self.image_base
            names.add(self.name(address))
        raise InvalidImage("unterminated import table")


def inspect(data):
    image = Image(data)
    if image.directory(14) is not None:
        raise InvalidImage("managed CLR image is not a native deployment")
    normal = image.imports(1, 20)
    delayed = image.imports(13, 32)
    forbidden = sorted(name for name in set(normal + delayed) if forbidden_import(name))
    if forbidden:
        raise InvalidImage("undeclared runtime dependencies: " + ", ".join(forbidden))
    return {"normal_imports": normal, "delay_imports": delayed, "clr_directory": False}


def inspect_named(data, name, context=None):
    basename = name.replace("\\", "/").rsplit("/", 1)[-1]
    try:
        if forbidden_import(basename):
            raise InvalidImage("packaged runtime library is forbidden: " + basename)
        return inspect(data)
    except InvalidImage as error:
        raise InvalidImage(f"{context or name}: {error}") from error


def inspect_archive(archive, name):
    entries = archive.infolist()
    if len(entries) > 4096:
        raise InvalidImage("too many package entries")
    reports = []
    total = 0
    for entry in entries:
        if entry.is_dir() or Path(entry.filename).suffix.lower() not in (".exe", ".dll"):
            continue
        total += entry.file_size
        if entry.flag_bits & 1 or entry.file_size > MAX_IMAGE_BYTES or total > 128 * 1024 * 1024:
            raise InvalidImage("encrypted or oversized packaged executable")
        with archive.open(entry) as stream:
            data = stream.read(MAX_IMAGE_BYTES + 1)
        result = inspect_named(data, entry.filename, name + "!" + entry.filename)
        reports.append({"file": name + "!" + entry.filename, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest(), **result})
    if not reports:
        raise InvalidImage("package contains no native executable")
    return reports


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("images", nargs="*", type=Path)
    parser.add_argument("--archive", action="append", default=[], type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    if not args.images and not args.archive:
        parser.error("at least one image or archive is required")
    reports = []
    try:
        for path in args.images:
            with path.open("rb") as stream:
                data = stream.read(MAX_IMAGE_BYTES + 1)
            result = inspect_named(data, str(path))
            reports.append({"file": path.name, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest(), **result})
        for path in args.archive:
            if path.stat().st_size > MAX_IMAGE_BYTES:
                raise InvalidImage("oversized package archive")
            with zipfile.ZipFile(path) as archive:
                reports.extend(inspect_archive(archive, path.name))
        text = json.dumps({"images": reports}, indent=2) + "\n"
        if args.report:
            args.report.write_text(text, encoding="utf-8")
        else:
            print(text, end="")
    except (OSError, InvalidImage, zipfile.BadZipFile, RuntimeError) as error:
        print(f"Native import audit failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
