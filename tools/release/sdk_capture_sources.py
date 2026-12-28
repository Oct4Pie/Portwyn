"""Prepare the pinned sysprof capture source supplement from three offline Debian inputs."""
from __future__ import annotations

import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import tarfile

PIN = "config/proton-sdk-capture.json"


def settings(root: Path) -> dict:
    return json.loads((root / PIN).read_text())


def pack(root: Path, inputs: Path, output: Path) -> None:
    spec = settings(root)
    if output.name != spec["archive"] or output.exists():
        raise ValueError("choose a new path with the pinned archive filename")
    contents = io.BytesIO()
    with tarfile.open(fileobj=contents, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for name, digest in sorted(spec["files"].items()):
            if Path(name).name != name:
                raise ValueError("invalid source member name")
            path = inputs / name
            if path.is_symlink():
                raise ValueError(f"symlink is not a source input: {name}")
            data = path.read_bytes()
            if sha256(data).hexdigest() != digest:
                raise ValueError(f"incorrect source input: {name}")
            member = tarfile.TarInfo(name)
            member.mode, member.size, member.mtime = 0o644, len(data), 0
            archive.addfile(member, io.BytesIO(data))
    data = contents.getvalue()
    if len(data) != spec["archive_size"] or sha256(data).hexdigest() != spec["archive_sha256"]:
        raise ValueError("prepared SDK source archive differs from its pin")
    with output.open("xb") as f:
        f.write(data)


def release_input_differences(delivery: dict, root: Path) -> list[str]:
    spec = settings(root)
    name = "sources/" + spec["archive"]
    row = delivery.get("files", {}).get(name, {})
    if row.get("sha256") != spec["archive_sha256"] or row.get("size") != spec["archive_size"]:
        return [f"{spec['id']}: missing or incorrect {name}"]
    return []


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("inputs", type=Path, help="folder with the three checksum-pinned files")
    ap.add_argument("output", type=Path, help="new tar path, outside source inputs")
    args = ap.parse_args()
    pack(Path(__file__).resolve().parents[2], args.inputs, args.output)
