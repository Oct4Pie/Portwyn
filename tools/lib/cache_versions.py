#!/usr/bin/env python3
"""Check the cache numbers in config/cache-versions.toml.

  cache_versions.py check
  cache_versions.py accept NAME [--number N]

`check` fails when the patches behind a number changed and nobody decided
whether the number must, or when copies of a number differ. After raising the
number everywhere, or after making sure that the cached output is the same,
`accept` records the new patches.
"""
from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import re
import sys
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib import patch_identity

ROOT = Path(__file__).resolve().parents[2]
CONFIG = "config/cache-versions.toml"


def inputs_digest(entry: dict, root: Path) -> str:
    files = sorted({path for pattern in entry["inputs"] for path in root.glob(pattern)})
    if not files:
        raise ValueError(f"no file matches {entry['inputs']}")
    rows = "".join(f"{patch_identity.sha256(path)}  {path.relative_to(root).as_posix()}\n" for path in files)
    return hashlib.sha256(rows.encode()).hexdigest()


def numbers(entry: dict, root: Path) -> list[tuple[str, int]]:
    found = []
    for place in [entry["source"], *entry["copies"]]:
        rows = [(path.relative_to(root).as_posix(), int(value) + place.get("add", 0))
                for path in sorted(root.glob(place["file"]))
                for value in re.findall(place["pattern"], path.read_text(), re.M)]
        if not rows:
            raise ValueError(f"{place['file']}: no number matches {place['pattern']}")
        # In a patch series, the last patch that sets the number wins.
        found += rows[-1:] if "*" in place["file"] else rows
    return found


def check(root: Path = ROOT) -> list[str]:
    problems = []
    for name, entry in tomllib.loads((root / CONFIG).read_text()).items():
        problems += [f"{name}: {file} has {value}, {CONFIG} has {entry['number']}"
                     for file, value in numbers(entry, root) if value != entry["number"]]
        if inputs_digest(entry, root) != entry["sha256"]:
            problems.append(f"{name}: its patches changed. If cached output changes, raise the number everywhere. "
                            f"Then run tools/lib/cache_versions.py accept {name}")
    return problems


def accept(name: str, number: int | None, root: Path = ROOT) -> None:
    path = root / CONFIG
    text = path.read_text()
    entry = tomllib.loads(text)[name]
    start = text.index(f"[{name}]\n")
    end = text.find("\n[", start) if "\n[" in text[start + 1:] else len(text)
    block = text[start:end]
    block = re.sub(r'(?m)^sha256 = ".*"$', f'sha256 = "{inputs_digest(entry, root)}"', block)
    if number is not None:
        block = re.sub(r"(?m)^number = \d+$", f"number = {number}", block)
    path.write_text(text[:start] + block + text[end:])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check")
    change = commands.add_parser("accept")
    change.add_argument("name")
    change.add_argument("--number", type=int)
    args = parser.parse_args()
    if args.command == "accept":
        accept(args.name, args.number)
    problems = check()
    print("\n".join(problems) or "cache numbers match")
    return bool(problems)


if __name__ == "__main__":
    sys.exit(main())
