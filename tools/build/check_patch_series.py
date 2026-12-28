#!/usr/bin/env python3
"""Apply a patch series in order to copies of the files it touches.

  check_patch_series.py [--revision REV] [--with-patch] [--skip-present] SOURCE PATCH...

Files come from REV of the git checkout SOURCE, or from its working files without
--revision. --with-patch uses patch(1), as some builders do. --skip-present
passes over a patch the source already has.
"""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

TOUCHED = re.compile(r"^(?:---|\+\+\+) (?:[ab]/)?([^\t\n]+)", re.MULTILINE)


def touched(patches: list[Path]) -> list[str]:
    names = {name for patch in patches for name in TOUCHED.findall(patch.read_text(errors="surrogateescape"))}
    return sorted(name for name in names if name != "/dev/null" and ".." not in Path(name).parts)


def content(source: Path, revision: str | None, name: str) -> bytes | None:
    if revision is None:
        path = source / name
        return path.read_bytes() if path.is_file() else None
    result = subprocess.run(["git", "-C", source, "show", f"{revision}:{name}"], capture_output=True)
    return result.stdout if result.returncode == 0 else None


def check(source: Path, patches: list[Path], revision: str | None = None,
          with_patch: bool = False, skip_present: bool = False) -> None:
    if not patches:
        raise ValueError("no patches given")
    if revision:
        subprocess.run(["git", "-C", source, "cat-file", "-e", f"{revision}^{{commit}}"], check=True)
    with tempfile.TemporaryDirectory(prefix="portwyn-series-") as directory:
        tree = Path(directory).resolve()
        for name in touched(patches):
            data = content(source, revision, name)
            if data is not None:
                (tree / name).parent.mkdir(parents=True, exist_ok=True)
                (tree / name).write_bytes(data)
        env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(tree.parent)}

        def apply(patch: Path, *options: str) -> subprocess.CompletedProcess:
            command = (["patch", "--batch", "--forward", "-p1", "-i", patch] if with_patch and not options
                       else ["git", "apply", *options, patch])
            return subprocess.run(command, cwd=tree, env=env, capture_output=True, text=True)

        for patch in (path.resolve() for path in patches):
            if skip_present and apply(patch, "--reverse", "--check").returncode == 0:
                continue
            result = apply(patch)
            if result.returncode:
                raise ValueError(f"{patch.name} does not apply: {(result.stderr or result.stdout).strip()}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--revision")
    parser.add_argument("--with-patch", action="store_true")
    parser.add_argument("--skip-present", action="store_true")
    parser.add_argument("source", type=Path)
    parser.add_argument("patches", type=Path, nargs="+")
    args = parser.parse_args()
    try:
        check(args.source, args.patches, args.revision, args.with_patch, args.skip_present)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        return 1
    print(f"{len(args.patches)} patches apply")
    return 0


if __name__ == "__main__":
    sys.exit(main())
