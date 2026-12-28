#!/usr/bin/env python3
"""One build at a time in a checkout; scripts/lib/build-lock calls this.

  build_lock.py take FILE PID COMMAND   lock descriptor 9, open on FILE, clear what a killed
                                        build left, and print the lock's name
  build_lock.py held FILE               exit 0 if PORTWYN_BUILD_LOCK names the lock in force

The lock belongs to the open file, so it ends with the last process that has it
open, however that process ends. What is written in FILE only says who it is.
"""
import fcntl
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.build import leftovers


def owner(path: Path) -> dict:
    try:
        value = json.loads(path.read_text())
        return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}


def busy(path: Path) -> bool:
    try:
        with path.open("r+") as stream:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except OSError:
        pass
    return False


def alive(pid) -> bool:
    try:
        os.kill(int(pid), 0)
    except (ProcessLookupError, TypeError, ValueError):
        return False
    except PermissionError:
        pass
    return True


def describe(path: Path) -> str:
    who = owner(path)
    text = (f"another build is running here: {who.get('command', 'unknown')} "
            f"(process {who.get('pid', '?')}, since {who.get('started', '?')}, in {who.get('folder', '?')})")
    if not alive(who.get("pid")):
        try:
            left = subprocess.run(["lsof", "-t", str(path)], capture_output=True, text=True, timeout=10).stdout.split()
        except (OSError, subprocess.TimeoutExpired):
            left = []
        left = [pid for pid in left if int(pid) not in (os.getpid(), os.getppid())]
        text += "; it has ended, but programs it started still run" + (f": {', '.join(left)}" if left else "")
    return text


def take(path: Path, pid: int, command: str) -> int:
    try:
        fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        print(describe(path), file=sys.stderr)
        return 1
    name = secrets.token_hex(16)
    data = json.dumps(dict(name=name, pid=pid, command=command.strip(), started=time.strftime("%F %T"),
                           folder=str(Path(__file__).resolve().parents[2])))
    os.ftruncate(9, 0)
    os.pwrite(9, data.encode(), 0)
    try:
        leftovers.clear(path.parent, name)
    except Exception as error:  # The builders check their sources themselves.
        print(f"could not clear what the last build left ({error}); the build goes on. "
              f"If it stops, remove {leftovers.journal(path.parent)} and try again", file=sys.stderr)
    print(name)
    return 0


def main() -> int:
    path = Path(sys.argv[2])
    if sys.argv[1] == "held":
        name = os.environ.get("PORTWYN_BUILD_LOCK")
        return 0 if name and owner(path).get("name") == name and busy(path) else 1
    return take(path, int(sys.argv[3]), sys.argv[4])


if __name__ == "__main__":
    sys.exit(main())
