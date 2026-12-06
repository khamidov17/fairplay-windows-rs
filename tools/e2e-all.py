"""Run portable Rust exam flows against copied FairPlay servers over loopback HTTP(S).

The DKU OJ endpoint is a local stand-in; Windows effects remain simulated.
Evidence is written under out/e2e-all-* without modifying the source checkout.
"""
import argparse
import importlib.util
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def schemes(value):
    values = value.split(",")
    if not values or len(values) > 2 or len(set(values)) != len(values) or any(v not in {"http", "https"} for v in values):
        raise argparse.ArgumentTypeError("schemes must be http, https, or http,https without duplicates")
    return values


def profile(value):
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_-]{0,63}", value):
        raise argparse.ArgumentTypeError("invalid Cargo profile")
    return "dev" if value == "debug" else value


def workspace_path(value, label):
    path = Path(value).resolve()
    if not path.is_relative_to(ROOT.resolve()) or path == ROOT.resolve():
        raise ValueError(f"{label} must remain inside the workspace")
    return path


def source_guard(source):
    source = source.resolve()

    def guard(event, args):
        paths = ()
        if event == "open":
            mode, flags = args[1], args[2]
            if (isinstance(mode, str) and any(c in mode for c in "wax+")) or (isinstance(flags, int) and flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND)):
                paths = args[:1]
        elif event in {"os.rename", "os.link"}:
            paths = args[:2]
        elif event == "os.symlink":
            paths = args[1:2]
        elif event in {"os.remove", "os.rmdir", "os.mkdir", "os.chmod", "os.utime", "os.truncate", "os.chown", "os.chflags", "os.setxattr", "os.removexattr"}:
            paths = args[:1]
        for value in paths:
            if event == "open" and isinstance(value, int):
                try:
                    mode = os.fstat(value).st_mode
                except OSError:
                    raise PermissionError("fixture descriptor cannot be verified") from None
                if stat.S_ISFIFO(mode) or stat.S_ISSOCK(mode):
                    continue
            if not isinstance(value, (str, bytes, os.PathLike)):
                raise PermissionError("fixture mutations require an absolute filesystem path")
            path = Path(os.fsdecode(value))
            if not path.is_absolute():
                raise PermissionError("fixture mutations require an absolute filesystem path")
            if path.resolve().is_relative_to(source):
                raise PermissionError("fixture source checkout is read-only")
    return guard


def server_keys():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
    seed = Ed25519PrivateKey.generate()
    return {"exit_private": X25519PrivateKey.generate().private_bytes_raw(),
            "signing_seed": seed.private_bytes_raw(),
            "signing_public": seed.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)}


def build_command(target, build_profile):
    configured = os.environ.get("CARGO")
    if configured:
        cargo = configured
    elif os.environ.get("CARGO_HOME"):
        cargo = str(Path(os.environ["CARGO_HOME"]) / "bin" / ("cargo.exe" if sys.platform == "win32" else "cargo"))
    else:
        cargo = "cargo"
    return [cargo, "build", "--locked", "-p", "fp-harness", "--bins", "--profile", build_profile, "--target-dir", str(target)]


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, default=None)
    parser.add_argument("--profile", type=profile, default="dev")
    parser.add_argument("--no-build", action="store_true")
    parser.add_argument("--schemes", type=schemes, default=schemes("http,https"))
    args = parser.parse_args(argv)
    source = args.source.resolve()
    if not all((source / "server" / name).is_dir() for name in ("app", "tools")):
        parser.error("source must contain server/app and server/tools")
    try:
        target = workspace_path(args.target_dir or os.environ.get("CARGO_TARGET_DIR") or ROOT / "target", "target directory")
        out = workspace_path(ROOT / "out", "evidence directory")
        if target.is_relative_to(source) or out.is_relative_to(source):
            raise ValueError("build output and evidence must not be inside the read-only source checkout")
    except ValueError as error:
        parser.error(str(error))
    if shutil.disk_usage(ROOT).free < 2 * 1024 ** 3:
        raise SystemExit("fewer than 2 GiB free; e2e stopped")
    if not args.no_build:
        subprocess.run(build_command(target, args.profile), cwd=ROOT, check=True)
    binary_profile = "debug" if args.profile == "dev" else args.profile
    suffix = ".exe" if sys.platform == "win32" else ""
    drivers = {name: target / binary_profile / (name + suffix) for name in ("fp-harness", "connect-driver", "managed-driver", "flow-driver")}
    for name, binary in drivers.items():
        if not binary.is_file():
            raise SystemExit(f"missing driver {name}; build fp-harness --bins for profile {args.profile}")
    audit = load("fairplay_e2e_audit", "local-server.py")
    sys.addaudithook(audit.loopback_only)
    sys.addaudithook(source_guard(source))
    flows = load("e2e_flows_main", "e2e_flows.py")
    managed = load("managed_server_e2e", "managed-server-e2e.py")
    fake = flows.fake
    out.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="e2e-all-", dir=out))
    report = {"scope": "real unmodified FairPlay server (copied), Rust logic crates, Win32 effects faked; Python HTTP(S) transport; DKU OJ is a harness stand-in", "results": {}}
    failed = False
    try:
        for scheme in args.schemes:
            counts = report["results"][scheme] = {}
            for kind in ("flows", "managed"):
                started = time.monotonic()
                oj = fixture = None
                try:
                    if kind == "flows":
                        oj = fake.FakeOj()
                        oj.start_serving()
                        app_files = folder / f"{scheme}-appfiles"
                        sha, _ = flows.build_app_files(app_files)
                        fixture = flows.FlowFixture(source, drivers["fp-harness"], folder / f"{scheme}-flows", scheme, oj, server_keys(), app_files, sha)
                    else:
                        fixture = managed.ManagedFixture(source, drivers["managed-driver"], folder / f"{scheme}-managed", scheme)
                    counts[kind] = len(fixture.run())
                except Exception as error:
                    failed = True
                    counts[kind] = f"FAILED: {type(error).__name__}: {error}"
                    print(f"FAIL {scheme} {kind}: {error}\n{traceback.format_exc()}", flush=True)
                finally:
                    for resource in (fixture, oj):
                        if resource is not None:
                            try:
                                resource.stop()
                            except Exception as error:
                                failed = True
                                previous = counts.get(kind, "interrupted")
                                counts[kind] = f"FAILED: cleanup {type(error).__name__}: {error}; prior result: {previous}"
                print(f"== {scheme} {kind}: {counts[kind]} assertions in {time.monotonic() - started:.0f}s", flush=True)
    finally:
        (folder / "report.json").write_text(json.dumps(report, indent=2))
        print(f"Evidence: {folder}", flush=True)
    total = sum(v for c in report["results"].values() for v in c.values() if isinstance(v, int))
    print(f"TOTAL {total} assertions; " + json.dumps(report["results"]), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
