#!/usr/bin/env python3
"""The repository files each step of build-product reads, and whether they stay as they are.

  step_inputs.py dirty STEP                   uncommitted files the step reads
  step_inputs.py note STEP FILE               write what they are now to FILE
  step_inputs.py changed STEP FILE            files it reads that changed since then
  step_inputs.py watch STEP FILE PID REPORT LABEL
      the same check while build-product (PID) runs the step; on a change it
      writes REPORT and stops the step, its containers with LABEL included
"""
import hashlib
import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.build import leftovers
from tools.build.build_cache import runtime_input

ROOT = Path(__file__).resolve().parents[2]
CARGO = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/")
SHARED = ("scripts/lib/", "tools/build/", "tools/lib/", "tools/graphics/shader_runtime.py")
HOST = "scripts/build/host/build-"
VENUS_HEADERS = ("tools/portwyn_",)
PROTON_PATCHES = tuple(f"patches/{name}{end}" for end in ("/", ".toml") for name in
                       ("dav1d", "dxvk", "fex", "fex-exp11", "gstreamer", "proton", "proton-exp11"))
# Prefixes, on top of SHARED.
READS = {
    "epoxy": (HOST + "epoxy-host", "config/epoxy"),
    "loader": (HOST + "vulkan-loader-host",),
    "moltenvk": (HOST + "moltenvk-host", "patches/moltenvk"),
    "dxmt": (HOST + "dxmt-host", "patches/dxmt"),
    "kosmickrisp": (HOST + "kosmickrisp", HOST + "spirv-tools-host", HOST + "vulkan-loader-host", "patches/kosmickrisp",
                    "patches/libclc/", "config/metal-shader-converter", "docs/third-party/", "tools/kk_", "tools/msc",
                    "tools/containers/", *VENUS_HEADERS),
    "venus": (HOST + "venus-host", HOST + "moltenvk-host", HOST + "epoxy-host", "patches/virglrenderer/",
              "patches/virglrenderer.toml", *VENUS_HEADERS),
    "cgl": (HOST + "virgl-cgl-host", "patches/virglrenderer", "tools/meson/", *VENUS_HEADERS),
    "drivers": (HOST, "patches/", "config/", "tools/tests/graphics/test_renderer_limits.py", "tools/tests/probes/transport/"),
    "kernel": ("scripts/build/guest/build-linux-4k", "tools/containers/linux-kernel-builder/"),
    "proton": ("scripts/build-proton-guest", "config/third-party-notices.json", "docs/third-party/xalia/", *PROTON_PATCHES),
}
# The app and its Mac programs. Rust tests read more, but nothing here builds them.
APP = ("assets/", "config/", "crates/", "docs/third-party/", "examples/", "guest/runtime/", "patches/", "scripts/build-runtime-guest",
       "scripts/build/", "scripts/check/check-renderer-sandbox", "tools/tests/probes/transport/renderer_", "tools/containers/",
       "scripts/check/moltenvk/check-moltenvk-routes", "tools/tests/probes/moltenvk/native-routes/", "guest/legacy-compat/",
       "guest/d3d11-smoke/", "guest/d3d12-smoke/",
       "tools/msc", "tools/release/", "tools/runtime_release_gate.py", "vendor/", "LICENSE", *CARGO)
RUNTIME = ("scripts/build/app/runtime-manifest-key", "scripts/build/app/verify-runtime-manifest-image", "tools/build/build_cache.py")
PACKAGE = ("scripts/build/app/", "crates/portwyn-host-tools/", "tools/runtime_release_gate.py")


def reads(step: str, path: str) -> bool:
    if path.endswith("AGENTS.md"):
        return False
    if step in READS:
        return path.startswith(SHARED + READS[step])
    if step == "runtime":
        return runtime_input(path) or path.startswith(RUNTIME)
    if step in ("verify", "package"):
        return runtime_input(path) or path.startswith(PACKAGE)
    if step in ("app", "app-dev"):
        return path.startswith(SHARED + APP) and not (path.startswith("crates/") and "/tests/" in path)
    raise SystemExit(f"unknown step: {step}")


def git(*arguments: str) -> list[str]:
    result = subprocess.run(["git", "-C", str(ROOT), *arguments, "-z"], check=True, capture_output=True, text=True)
    return [name for name in result.stdout.split("\0") if name]


def new_files() -> list[str]:
    # No step reads a new file at the top of the checkout.
    return [name for name in git("ls-files", "--others", "--exclude-standard") if "/" in name]


def dirty(step: str) -> list[str]:
    return sorted(name for name in git("diff", "--name-only", "HEAD") + new_files() if reads(step, name))


def state(name: str) -> list | None:
    """Times, and what makes a file the same one: mode, last write and content."""
    path = ROOT / name
    try:
        info = path.lstat()
        content = os.readlink(path).encode() if stat.S_ISLNK(info.st_mode) else path.read_bytes()
    except (FileNotFoundError, NotADirectoryError, IsADirectoryError):
        return None
    return [info.st_ctime_ns, info.st_mode, info.st_mtime_ns, hashlib.sha256(content).hexdigest()]


def note(step: str) -> dict[str, list | None]:
    return {name: state(name) for name in step_files(step)}


def changed(step: str, noted: dict[str, list | None]) -> list[str]:
    """The step's files written, replaced, added or deleted since `noted`. An edit that was undone
    counts too, by its new modification time. Attributes and hard links change only the ctime.
    Times are compared with the noted ones, not with the clock."""
    found = []
    for name in {*noted, *step_files(step)}:
        before = noted.get(name)
        try:
            same = before is not None and (ROOT / name).lstat().st_ctime_ns == before[0]
        except (FileNotFoundError, NotADirectoryError):
            same = False
        if same:
            continue
        now = state(name)
        if now and before and now[1:] == before[1:]:
            noted[name] = now
        elif now != before:
            found.append(name)
    return sorted(found)


def step_files(step: str) -> list[str]:
    # HEAD, not the index: a file removed with `git rm` is still an input.
    return [name for name in {*git("ls-tree", "-r", "--name-only", "HEAD"), *new_files()} if reads(step, name)]


def processes() -> dict[int, tuple[int, str]]:
    """Parent and start time by process number. The start time tells a reused number from the first one."""
    rows = subprocess.run(["ps", "-axo", "pid=,ppid=,stat=,lstart="], capture_output=True, text=True,
                          env={**os.environ, "LC_ALL": "C"}).stdout.splitlines()
    return {int(pid): (int(parent), start) for pid, parent, state, start in (row.split(None, 3) for row in rows)
            if not state.startswith("Z")}


def below(table: dict[int, tuple[int, str]], known: dict[int, str]) -> dict[int, str]:
    """The `known` processes that still run and all under them, without this one and its own."""
    children: dict[int, list[int]] = {}
    for pid, (parent, _) in table.items():
        children.setdefault(parent, []).append(pid)
    queue = [pid for pid, start in known.items() if table.get(pid, (0, ""))[1] == start]
    found = {}
    while queue:
        pid = queue.pop()
        if pid != os.getpid() and pid not in found:
            found[pid] = table[pid][1]
            queue += children.get(pid, [])
    return found


def stop(parent: int, label: str, patience: float = 900) -> list[str]:
    """End the step. What runs now is asked to end, once. What starts later is the builders' own
    clean-up and is left alone, until patience ends. Returns the commands that had to be killed."""
    table = processes()
    # The parent, build-product, is not signalled itself.
    first = below(table, {parent: table[parent][1]}) if parent in table else {}
    for pid in first.keys() - {parent}:
        send(pid, signal.SIGTERM)
    end, killed = time.monotonic() + patience, {}
    while running := below(processes(), first).keys() - {parent}:
        if time.monotonic() > end:
            for line in subprocess.run(["ps", "-o", "pid=,command=", "-p", ",".join(map(str, running))],
                                       capture_output=True, text=True).stdout.splitlines():
                pid, _, command = line.strip().partition(" ")
                killed.setdefault(pid, command.strip()[:120])
            for pid in running:
                send(pid, signal.SIGKILL)
        # A container's first process ignores the signal its client passes on.
        try:
            containers = subprocess.run(["docker", "ps", "-q", "--filter", f"label=portwyn.build={label}"],
                                        capture_output=True, text=True, timeout=30).stdout.split()
            if containers:
                subprocess.run(["docker", "stop", "-t", "10", *containers], capture_output=True, timeout=60)
        except (OSError, subprocess.TimeoutExpired):
            pass
        time.sleep(1)
    return list(killed.values())


def send(pid: int, number: int) -> None:
    try:
        os.kill(pid, number)
    except ProcessLookupError:
        pass


def watch(step: str, noted: dict[str, list | None], parent: int, report: Path, label: str) -> int:
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    wait = float(os.environ.get("PORTWYN_WATCH_SECONDS", "30"))
    due = time.monotonic() + wait
    while os.getppid() == parent:
        time.sleep(min(1.0, wait))
        if time.monotonic() < due:
            continue
        if found := changed(step, noted):
            report.write_text("\n".join(found) + "\n")
            killed = stop(parent, label, float(os.environ.get("PORTWYN_STOP_SECONDS", "900")))
            if killed:
                left = leftovers.left(ROOT / "build")
                report.with_suffix(".killed").write_text("".join(
                    [f"killed before its clean-up ended: {command}\n" for command in killed]
                    + [f"left behind, the next build clears it: {path}\n" for path in left]))
            return 0
        due = time.monotonic() + wait
    return 0


def main() -> int:
    command, step = sys.argv[1:3]
    if command == "dirty":
        found = dirty(step)
    elif command == "changed":
        found = changed(step, json.loads(Path(sys.argv[3]).read_text()))
    elif command == "note":
        Path(sys.argv[3]).write_text(json.dumps(note(step)))
        return 0
    elif command == "watch":
        return watch(step, json.loads(Path(sys.argv[3]).read_text()), int(sys.argv[4]), Path(sys.argv[5]), sys.argv[6])
    else:
        raise SystemExit(__doc__)
    print("\n".join(found), end="\n" if found else "")
    return 0


if __name__ == "__main__":
    sys.exit(main())
