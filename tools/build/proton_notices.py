#!/usr/bin/env python3
"""Copy the notices of what Proton's build downloads into its output.

Proton fetches some libraries while it builds, so its checkout has no licence
for them. The texts come from the archives and crates this build used, which
must match "proton_downloads" in config/third-party-notices.json.
tools/build/third_party_notices.py reads the result.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys
import tarfile
import tomllib
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.build.third_party_notices import PROTON_NOTICES, digest, notice_name

ROOT = Path(__file__).resolve().parents[2]
CRATES = "obj-gst_plugins_rs-aarch64/aarch64-unknown-linux-gnu/release/deps"
CRATE = re.compile(r"cargo-home/(registry/src/[^/\s]+/[^/\s]+|git/checkouts/[^/\s]+/[^/\s]+/\S+?)/src/")


def pins(root: Path = ROOT) -> list[dict]:
    return json.loads((root / "config/third-party-notices.json").read_text())["proton_downloads"]


def archive_texts(archive: Path) -> dict[str, bytes]:
    """Notices in an archive, by their path below its one top folder."""
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as source:
            found = {name: source.read(name) for name in source.namelist()
                     if notice_name(name) and not name.endswith("/")}
    else:
        with tarfile.open(archive) as source:
            found = {member.name: source.extractfile(member).read() for member in source
                     if member.isfile() and notice_name(member.name)}
    return {name.removeprefix("./").partition("/")[2]: data for name, data in found.items()}


def download(pin: dict, folders: list[Path], root: Path) -> tuple[dict, dict[str, bytes]]:
    name = pin["url"].rsplit("/", 1)[1]
    archive = next((path for folder in folders for path in sorted(folder.glob("**/" + name)) if path.is_file()), None)
    if archive is None:
        raise ValueError(f"{pin['id']}: the build has no {name}")
    if digest(archive) != pin["sha256"]:
        raise ValueError(f"{pin['id']}: {name} is not the pinned archive")
    if "texts" in pin:  # The archive has no licence text.
        folder = root / pin["texts"]
        texts = {path.name: path.read_bytes() for path in sorted(folder.iterdir()) if notice_name(path.name)}
    else:
        texts = archive_texts(archive)
    return {key: pin[key] for key in ("id", "version", "license", "repository", "url", "sha256")}, texts


def crates(build: Path) -> list[tuple[dict, dict[str, bytes]]]:
    """The crates compiled into libgstdav1d.so, from the compiler's dependency files."""
    # build-proton-guest mounts the sibling host cache at /build/proton/cargo-home.
    # Older build trees kept sources inline. Never mix the two stores: a stale inline
    # crate could carry different notices from what the container actually compiled.
    mounted = build.with_name(build.name + "-cache") / "cargo-home"
    cargo = mounted if mounted.is_dir() else build / "cargo-home"
    folders = {cargo / match for path in sorted((build / CRATES).glob("*.d"))
               for match in CRATE.findall(path.read_text())}
    if not folders:
        raise ValueError("the build has no dependency files for libgstdav1d.so")
    lock = tomllib.loads((build / "src-gst_plugins_rs/Cargo.lock").read_text())
    locked = {(row["name"], row["version"]): row for row in lock["package"]}
    found = []
    for folder in sorted(folders):
        package = tomllib.loads((folder / "Cargo.toml").read_text())["package"]
        name, version = package["name"], package["version"]
        pin = locked[name, version]
        texts = {path.name: path.read_bytes() for path in sorted(folder.iterdir())
                 if path.is_file() and notice_name(path.name)}
        found.append((dict(id=f"proton-crate-{name}-{version}", version=version, license=package.get("license"),
                           repository=package.get("repository"), source=pin["source"],
                           sha256=pin.get("checksum")), texts))
    return found


def current(output: Path, root: Path = ROOT) -> bool:
    """Whether the output has the notices of the pinned downloads and of the crates."""
    try:
        rows = {row["id"]: row for row in json.loads((output / "index.json").read_text())["components"]}
        return (any(name.startswith("proton-crate-") for name in rows)
                and all(rows[pin["id"]]["sha256"] == pin["sha256"] for pin in pins(root))
                and all(hashlib.sha256((output / name / text).read_bytes()).hexdigest() == expected
                        for name, row in rows.items() for text, expected in row["files"].items()))
    except (OSError, KeyError, ValueError):
        return False


def collect(build: Path, contrib: Path, output: Path, root: Path = ROOT) -> int:
    folders = [contrib, *sorted(build.glob("obj-piper*"))]
    found = [download(pin, folders, root) for pin in pins(root)] + crates(build)
    if output.exists():
        shutil.rmtree(output)
    rows = []
    for row, texts in found:
        if not texts:
            raise ValueError(f"{row['id']}: no licence text")
        for name, data in texts.items():
            path = output / row["id"] / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        rows.append(dict(row, files={name: hashlib.sha256(data).hexdigest() for name, data in sorted(texts.items())}))
    rows.sort(key=lambda row: row["id"])
    (output / "index.json").write_text(json.dumps(dict(schema_version=1, components=rows), indent=2) + "\n")
    return len(rows)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--build", type=Path, required=True, help="Proton's build folder")
    parser.add_argument("--contrib", type=Path, required=True, help="the folder of its own downloads")
    parser.add_argument("--output", type=Path, required=True, help="the built Proton")
    args = parser.parse_args()
    output = args.output / PROTON_NOTICES
    try:
        if not current(output):
            print(f"{collect(args.build, args.contrib, output)} notices of Proton's downloads")
    except (OSError, KeyError, ValueError, tarfile.TarError, zipfile.BadZipFile) as error:
        print(f"proton_notices: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
