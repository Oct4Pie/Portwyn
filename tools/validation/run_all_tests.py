#!/usr/bin/env python3
"""Run every Python test file by itself.

Fails on a failed test, a file that runs none, a time limit, and any script or
skip that tools/validation/allowed_tests.txt doesn't list. The list must match exactly, so
a test that starts running again has to be taken off it.
"""

from __future__ import annotations

import argparse
import ast
import concurrent.futures as futures
from dataclasses import dataclass, field
import functools
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]


@dataclass
class Allowed:
    scripts: set[str] = field(default_factory=set)
    skips: dict[str, set[int]] = field(default_factory=dict)
    containers: dict[str, str] = field(default_factory=dict)
    needs_cache: set[str] = field(default_factory=set)
    slow: dict[str, int] = field(default_factory=dict)
    rust_ignored: int = 0


@dataclass
class Row:
    module: str
    state: str
    ran: int = 0
    skipped: int = 0
    seconds: float = 0
    text: str = ""


def read_allowed(path: Path) -> Allowed:
    allowed = Allowed()
    for number, raw in enumerate(path.read_text().splitlines(), 1):
        fields = raw.split("#", 1)[0].split()
        if not fields:
            continue
        reason = raw.partition("#")[2].strip()
        if fields[0] == "script" and len(fields) == 2:
            allowed.scripts.add(fields[1])
        elif fields[0] == "skip" and len(fields) == 3 and reason:
            allowed.skips[fields[1]] = counts(fields[2])
        elif fields[0] == "container" and len(fields) == 3 and reason:
            allowed.containers[fields[1]] = fields[2]
        elif fields[0] == "needs-cache" and len(fields) == 2:
            allowed.needs_cache.add(fields[1])
        elif fields[0] == "slow" and len(fields) == 3 and reason:
            allowed.slow[fields[1]] = int(fields[2])
        elif fields[0] == "rust-ignored" and len(fields) == 2:
            allowed.rust_ignored = int(fields[1])
        else:
            raise ValueError(f"{path}:{number}: want 'script FILE', 'rust-ignored COUNT', 'skip MODULE COUNTS # reason', "
                             "'container MODULE IMAGE # reason', 'slow MODULE SECONDS # reason' or 'needs-cache MODULE'")
    return allowed


def counts(text: str) -> set[int]:
    """'0,45' is none or all; '0-3' is any number up to 3."""
    found = set()
    for part in text.split(","):
        low, _, high = part.partition("-")
        found |= set(range(int(low), int(high or low) + 1))
    return found


@functools.cache
def has_image(image: str) -> bool:
    try:
        return not subprocess.run(["docker", "image", "inspect", image], stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, timeout=30).returncode
    except (OSError, subprocess.TimeoutExpired):
        return False


def container_command(root: Path, module: str, image: str, limit: int) -> list[str]:
    """Tests that write to /opt and /usr/local, in a throwaway copy of the guest's image."""
    return ["docker", "run", "--rm", "--network", "none", "--memory", "1g", "--cpus", "2",
            *(part for name in ("config", "guest", "scripts", "tools") for part in ("-v", f"{root / name}:/src/{name}:ro")),
            "-w", "/src", "-e", "PORTWYN_DESKTOP_LAUNCHER_TESTS=1", "-e", "PYTHONDONTWRITEBYTECODE=1", "-e", "PYTHONPATH=tools:.",
            image, "sh", "-ec", """
install -D -m644 config/steam-runtime-packages.json /usr/local/share/portwyn/steam-runtime-packages.json
exec timeout "$1" python3 -m unittest -v "$2"
""", "sh", str(limit), module]


def has_tests(path: Path) -> bool:
    """Own tests, or a load_tests hook; inherited ones show up when the file runs."""
    tree = ast.parse(path.read_text())
    return any(isinstance(node, ast.FunctionDef) and node.name.startswith(("test", "load_tests"))
               for node in ast.walk(tree)) or any(isinstance(node, ast.ClassDef) and node.bases for node in tree.body)


def judge(module: str, code: int, text: str, want: set[int]) -> Row:
    ran = re.search(r"^Ran (\d+) test", text, re.M)
    # A class skipped in setUpClass is one skip and no test, so use the summary.
    skipped = re.search(r"skipped=(\d+)", text)
    row = Row(module, "ok", int(ran[1]) if ran else 0, int(skipped[1]) if skipped else 0, text=text)
    if code == 5 or (code == 0 and not row.ran and not row.skipped):
        row.state = "NO TESTS RAN"
    elif code:
        row.state = f"FAILED ({code})"
    elif row.skipped not in want:
        row.state = f"SKIPPED {row.skipped}, listed {max(want)}"
    return row


def run(root: Path, path: Path, allowed: Allowed, limit: int, cache: bool) -> Row:
    name = path.relative_to(root).as_posix()
    module = name[:-3].replace("/", ".")
    if name in allowed.scripts:
        return Row(module, "script")
    if not cache and module in allowed.needs_cache:
        return Row(module, "needs .cache")
    if not has_tests(path):
        return Row(module, "NO TESTS, and not listed as a script")
    start = time.monotonic()
    environment = dict(os.environ, PYTHONPATH=f"tools{os.pathsep}.", PYTHONDONTWRITEBYTECODE="1")
    limit = max(limit, allowed.slow.get(module, 0))
    command, want = [sys.executable, "-m", "unittest", "-v", module], allowed.skips.get(module, {0})
    if (image := allowed.containers.get(module)) and has_image(image):
        command, want = container_command(root, module, image, limit), {0}
    process = subprocess.Popen(command, cwd=root, text=True,
                               errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               env=environment, start_new_session=True)
    try:
        text = process.communicate(timeout=limit)[0]
        row = judge(module, process.returncode, text, want)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        row = Row(module, "TIMED OUT", text=process.communicate()[0] or "")
    row.seconds = time.monotonic() - start
    return row


def rust_problems(text: str, code: int, allowed: Allowed) -> list[str]:
    """What a cargo test log shows beyond its exit code."""
    results = re.findall(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", text, re.M)
    passed, failed, ignored = (sum(int(row[index]) for row in results) for index in range(3))
    problems = [f"cargo test exited {code}, {failed} failed"] if code or failed else []
    if not passed:
        problems.append("no Rust test ran")
    if ignored != allowed.rust_ignored:
        problems.append(f"{ignored} Rust tests ignored, listed {allowed.rust_ignored}")
    print(f"Rust: {len(results)} programs, {passed} tests, {ignored} ignored, {len(problems)} bad")
    return problems


def run_rust(root: Path, allowed: Allowed) -> bool:
    """PORTWYN_TESTS_STRICT makes a test fail where it would return early for want of a tool."""
    process = subprocess.Popen(["cargo", "test", "--workspace", "--locked", "--no-fail-fast"], cwd=root, text=True,
                               errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               env=dict(os.environ, PORTWYN_TESTS_STRICT="1"))
    lines = []
    for line in process.stdout:
        lines.append(line)
        if re.match(r"test .* FAILED|error|---- ", line):
            print(line, end="")
    problems = rust_problems("".join(lines), process.wait(), allowed)
    print("".join(f"  {problem}\n" for problem in problems), end="")
    return bool(problems)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--allowed", type=Path)
    parser.add_argument("--only", default="", help="run files whose path contains this")
    parser.add_argument("--jobs", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=300, help="seconds for one file; a longer listed one wins")
    parser.add_argument("--without-cache", action="store_true",
                        help="this machine has no .cache: leave out the tests listed as needing it")
    parser.add_argument("--rust", action="store_true", help="also run the Rust workspace")
    args = parser.parse_args()
    root = args.root.resolve()
    allowed = read_allowed(args.allowed or Path(__file__).with_name("allowed_tests.txt"))
    files = sorted(path for path in (root / "tools/tests").rglob("test_*.py") if args.only in str(path.relative_to(root)))
    if not files:
        print("no test files found", file=sys.stderr)
        return 1
    with futures.ThreadPoolExecutor(args.jobs) as pool:
        rows = list(pool.map(lambda path: run(root, path, allowed, args.timeout, not args.without_cache), files))
    good = ("ok", "script", "needs .cache")
    bad = [row for row in rows if row.state not in good]
    for row in rows:
        if row.state == "needs .cache":
            print(f"left out, needs .cache: {row.module}")
        elif row.state == "ok" and row.skipped:
            reasons = sorted(set(re.findall(r"\bskipped (['\"])(.*)\1$", row.text, re.M)))
            print(f"skipped {row.skipped} of {max(row.ran, row.skipped)}: {row.module}: {'; '.join(text for _, text in reasons)[:200]}")
    for row in bad:
        print(f"{row.state}: {row.module}")
        for line in re.findall(r"^(?:ERROR|FAIL): .*|^.*\bskipped ['\"].*$|^\w*(?:Error|Exit)\b.*$", row.text, re.M)[:6]:
            print("   ", line[:200])
    if not args.only:
        present = {path.relative_to(root).as_posix() for path in files}
        modules = {name[:-3].replace("/", ".") for name in present}
        for stale in sorted((allowed.scripts - present) | ((set(allowed.skips) | set(allowed.slow) | set(allowed.containers) | allowed.needs_cache) - modules)):
            print(f"note: listed, but there is no such file: {stale}")
    count = {state: sum(row.state == state for row in rows) for state in good}
    print(f"{len(rows)} files, {sum(row.ran for row in rows)} tests, {sum(row.skipped for row in rows)} skipped, "
          f"{count['script']} scripts, {count['needs .cache']} left out for want of .cache, {len(bad)} bad")
    return bool(bad) | (args.rust and run_rust(root, allowed))


if __name__ == "__main__":
    raise SystemExit(main())
