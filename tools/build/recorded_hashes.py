#!/usr/bin/env python3
"""Name every hash of one of our own files that a build script records and that is out of date.

A script records a hash as NAME_sha256=HASH beside NAME="$project_dir/FILE", or compares one
with HASH. A patch counts by its identity (tools/lib/patch_identity.py). Hashes of downloads
are left to the builders, and those in patches/*.toml to tools/lib/patch_manifest.py.
"""
from __future__ import annotations

import hashlib
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib import patch_identity, patch_manifest

ROOT = Path(__file__).resolve().parents[2]
HASH = r"(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])"
# Other records: the file, a pattern for what stands before the hash, and the file it is of.
OTHERS = (
    ("tools/build/build_dependency_payload.py", "WINETRICKS_SHA = '", "vendor/windows-dependencies/winetricks"),
    ("tools/build/build_dependency_payload.py", "UMU_SHA = '", "vendor/windows-dependencies/umu-protonfixes.tar.gz"),
    ("config/steam-client-linuxarm64.lock.toml", r'\[manifest\][^\[]*\nsha256 = "', "config/steam-client-linuxarm64.manifest.vdf"),
    ("config/proton-sdk-capture.json", r'"notice_sha256": "', "tools/containers/sysprof-capture-copyright"),
)
# It lists Venus patches that change no shader, with their identities.
SHADER_RUNTIME = "tools/graphics/shader_runtime.py"


def script(text: str, root: Path = ROOT) -> list[tuple[int, str, list[str]]]:
    """Line, hash and files of each record in a shell script; several files have one hash of their hashes."""
    found, files, names = [], {}, []
    # Joined lines keep the count: the line breaks move to the end.
    text = re.sub(r"(?:.*\\\n)+.*", lambda m: m[0].replace("\\\n", " ") + "\n" * m[0].count("\\\n"), text)
    for number, line in enumerate(text.split("\n"), 1):
        if emitted := patch_manifest.EMIT.match(line):
            line = patch_manifest.emit(emitted[2], root)
        if loop := re.match(r"\s*for name in ([^;$]+); do$", line):
            names = loop[1].split()
        for name, own, path in re.findall(r'(?m)^\s*(\w+)="(\$\1 )?\$project_dir/([^"]+)"$', line):
            paths = [path.replace("$name", each) for each in names] if "$name" in path else [path]
            files[name] = (files.get(name, []) if own else []) + paths
        if emitted:
            continue
        for name, digest in re.findall(rf"(?m)^\s*(\w+)_sha(?:256)?=({HASH})$", line):
            found.append((number, digest, files.get(name, [])))
        if compared := re.search(rf"\$(\w+?)(?:_sha256)?\".*=\s+({HASH})", line):
            found.append((number, compared[2], files.get(compared[1], [])))
    return [row for row in found if row[2] and all("$" not in path and not path.startswith("build/") for path in row[2])]


def digest(paths: list[str], root: Path = ROOT) -> str:
    hashes = [patch_identity.digest(path, (root / path).read_bytes()) for path in paths]
    return hashes[0] if len(hashes) == 1 else hashlib.sha256("".join(f"{one}\n" for one in hashes).encode()).hexdigest()


def records(root: Path = ROOT) -> list[tuple[str, int, str, list[str]]]:
    names = subprocess.run(["git", "-C", str(root), "ls-files", "-z", "--", "scripts"],
                           check=True, capture_output=True, text=True).stdout.split("\0")
    found = [(name, *row) for name in names if (root / name).is_file() for row in script((root / name).read_text(), root)]
    for name, before, path in OTHERS:
        text = (root / name).read_text()
        match = re.search(f"{before}({HASH})", text)
        if not match:
            raise ValueError(f"{name}: no hash of {path}")
        found.append((name, text.count("\n", 0, match.start(1)) + 1, match[1], [path]))
    text = (root / SHADER_RUNTIME).read_text()
    for match in re.finditer(rf'"([\w.-]+\.patch)",\s*"({HASH})"', text):
        found.append((SHADER_RUNTIME, text.count("\n", 0, match.start(2)) + 1, match[2], [f"patches/mesa/{match[1]}"]))
    return found


def main() -> int:
    found, old = records(), 0
    for name, line, recorded, paths in found:
        missing = [path for path in paths if not (ROOT / path).is_file()]
        now = "" if missing else digest(paths)
        if now != recorded:
            old += 1
            what = paths[0] if len(paths) == 1 else f"{len(paths)} files from {paths[0]}"
            print(f"{name}:{line}: " + (f"{missing[0]} is missing" if missing else f"{what} changed, now {now}"),
                  file=sys.stderr)
    print(f"{len(found) - old} recorded hashes are right")
    return 1 if old else 0


if __name__ == "__main__":
    sys.exit(main())
