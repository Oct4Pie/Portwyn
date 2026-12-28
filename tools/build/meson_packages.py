#!/usr/bin/env python3
"""Fetch the archives that Meson wrap files name, before a build needs them.

  meson_packages.py SOURCE REVISION FOLDER NAME...

The wrap files are read from REVISION of the git checkout SOURCE. FOLDER is Meson's
MESON_PACKAGE_CACHE_DIR, so the build can run without a network.
"""
from __future__ import annotations

import configparser
import hashlib
from pathlib import Path
import subprocess
import sys


def packages(text: str) -> list[tuple[str, str, list[str]]]:
    """File name, SHA-256 and addresses of a wrap file's archive and patch."""
    parser = configparser.ConfigParser(interpolation=None)
    parser.read_string(text)
    wrap = parser["wrap-file"]
    return [(wrap[f"{kind}_filename"], wrap[f"{kind}_hash"],
             [wrap[key] for key in (f"{kind}_url", f"{kind}_fallback_url") if key in wrap])
            for kind in ("source", "patch") if f"{kind}_filename" in wrap]


def fetch(folder: Path, name: str, digest: str, urls: list[str]) -> str | None:
    """Put one file in the folder; the reason if that fails."""
    path = folder / name
    if path.is_file() and hashlib.sha256(path.read_bytes()).hexdigest() == digest:
        return None
    reason = f"no address for {name}"
    for url in urls:
        result = subprocess.run(["curl", "-fsSL", "--retry", "2", "--max-time", "60", url], capture_output=True)
        if result.returncode:
            reason = f"cannot download {url}"
        elif hashlib.sha256(result.stdout).hexdigest() != digest:
            reason = f"checksum mismatch for {url}"
        else:
            folder.mkdir(parents=True, exist_ok=True)
            temporary = path.with_name(name + ".tmp")
            temporary.write_bytes(result.stdout)
            temporary.replace(path)
            return None
    return reason


def main() -> int:
    source, revision, folder, *names = sys.argv[1:]
    failed = 0
    for name in names:
        text = subprocess.run(["git", "-C", source, "show", f"{revision}:subprojects/{name}.wrap"],
                              check=True, capture_output=True, text=True).stdout
        for package in packages(text):
            if reason := fetch(Path(folder), *package):
                print(reason, file=sys.stderr)
                failed = 1
    return failed


if __name__ == "__main__":
    sys.exit(main())
