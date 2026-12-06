import argparse
import hashlib
import json
import re
from pathlib import Path
import zipfile


def build(app, destination, version):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid fixture version")
    destination.mkdir(parents=True, exist_ok=True)
    package = destination / f"FairPlay.Exam-{version}-full.nupkg"
    with zipfile.ZipFile(package, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(
            "FairPlay.Exam.nuspec",
            f"<package><metadata><id>FairPlay.Exam</id><version>{version}</version></metadata></package>",
        )
        for path in sorted(app.rglob("*")):
            if path.is_symlink():
                raise ValueError("fixture cannot include links")
            if path.is_file():
                archive.write(path, "lib/app/" + path.relative_to(app).as_posix())
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    feed = {"Assets": [{
        "PackageId": "FairPlay.Exam",
        "Version": version,
        "Type": "Full",
        "FileName": package.name,
        "Size": package.stat().st_size,
        "SHA256": digest,
    }]}
    (destination / "releases.win.json").write_text(json.dumps(feed), encoding="utf-8")
    return package


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--version", required=True)
    args = parser.parse_args()
    build(args.app, args.out, args.version)
