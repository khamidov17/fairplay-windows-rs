"""Run every real-server exam flow of the Rust app, over plain HTTP and certificate-verified HTTPS.

    python tools/e2e-all.py --source <fairplay checkout> [--target-dir target] [--no-build]

Builds the three drivers (`fp-harness` bins) unless --no-build, then for each scheme starts an unmodified copy of the
FairPlay server (`<source>/server/app`, a fake DKU OJ on a loopback port, generated test CA for HTTPS) and runs:

  connect + native OJ + generic external + update + pinned-TLS flows   (tools/server-e2e.py, tools/e2e_flows.py)
  managed exam flows                                                   (tools/managed-server-e2e.py)

Exit status 0 only when every assertion passed. The report (counts per scheme) is out/e2e-all-*/report.json.
Needs Python 3.11+ with tools/server-e2e-requirements.txt (the subset of server/requirements.txt the server needs).
"""
import argparse
import base64
import importlib.util
import json
import shutil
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


def server_keys():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
    seed = Ed25519PrivateKey.generate()
    return {"exit_private": X25519PrivateKey.generate().private_bytes_raw(),
            "signing_seed": seed.private_bytes_raw(),
            "signing_public": seed.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, default=None, help="cargo target directory (default: target, or CARGO_TARGET_DIR)")
    parser.add_argument("--profile", default="debug")
    parser.add_argument("--no-build", action="store_true")
    parser.add_argument("--schemes", default="http,https")
    args = parser.parse_args()
    if shutil.disk_usage(ROOT).free < 1.5 * 1024 ** 3:
        raise SystemExit("fewer than 1.5 GiB free; e2e stopped")
    import os
    target = args.target_dir or Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
    suffix = ".exe" if sys.platform == "win32" else ""
    if not args.no_build:
        cargo = os.environ.get("CARGO", "cargo")
        subprocess.run([cargo, "build", "--locked", "-p", "fp-harness", "--bins"] + (["--release"] if args.profile == "release" else []), cwd=ROOT, check=True)
    harness = target / args.profile / ("fp-harness" + suffix)
    for name in ("fp-harness", "connect-driver", "managed-driver", "flow-driver"):
        if not (target / args.profile / (name + suffix)).is_file():
            raise SystemExit(f"missing driver {name}; build with: cargo build -p fp-harness --bins")
    flows, managed, fake = load("e2e_flows_main", "e2e_flows.py"), load("managed_server_e2e", "managed-server-e2e.py"), None
    import e2e_fake_oj as fake
    out = ROOT / "out"
    out.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="e2e-all-", dir=out))
    report = {"scope": "real unmodified FairPlay server (copied), Rust logic crates, Win32 effects faked; Python HTTP(S) transport; DKU OJ is a harness stand-in", "results": {}}
    failed = False
    try:
        for scheme in args.schemes.split(","):
            counts = {}
            for kind in ("flows", "managed"):
                started = time.time()
                oj = None
                fixture = None
                try:
                    if kind == "flows":
                        oj = fake.FakeOj()
                        oj.start_serving()
                        app_files = folder / f"{scheme}-appfiles"
                        sha, _ = flows.build_app_files(app_files)
                        fixture = flows.FlowFixture(args.source.resolve(), harness, folder / f"{scheme}-flows", scheme, oj, server_keys(), app_files, sha)
                    else:
                        fixture = managed.ManagedFixture(args.source.resolve(), target / args.profile / ("managed-driver" + suffix), folder / f"{scheme}-managed", scheme)
                    counts[kind] = len(fixture.run())
                except BaseException as error:
                    failed = True
                    counts[kind] = f"FAILED: {type(error).__name__}: {error}"
                    print(f"FAIL {scheme} {kind}: {error}\n{traceback.format_exc()}", flush=True)
                finally:
                    if fixture is not None:
                        fixture.stop()
                    if oj is not None:
                        oj.stop()
                print(f"== {scheme} {kind}: {counts[kind]} assertions in {time.time() - started:.0f}s", flush=True)
            report["results"][scheme] = counts
    finally:
        (folder / "report.json").write_text(json.dumps(report, indent=2))
        print(f"Evidence: {folder}", flush=True)
    total = sum(v for c in report["results"].values() for v in c.values() if isinstance(v, int))
    print(f"TOTAL {total} assertions; " + json.dumps(report["results"]), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
