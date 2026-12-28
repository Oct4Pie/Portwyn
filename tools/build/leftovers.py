#!/usr/bin/env python3
"""What a build that was killed leaves behind, and how the next one puts it right.

  leftovers.py begin SOURCE   call before patching a clean checkout
  leftovers.py end SOURCE     call when the patches are off again

While a build has the lock, build/build.journal lists the temporary paths it made
(shims/mktemp). Its first line names this .cache and the build, whose containers carry
that name (shims/docker). A checkout being patched holds a marker. The next build to
take the lock clears these, and empty lock folders of builders that no longer run,
but only inside its own .cache and the temporary folder: a copy of a .cache
must not reach into the original.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

MARKER = "portwyn-patching"
# Made with mktemp and kept on purpose: test evidence and sources set aside.
KEPT = ("media-regression.", "previous-meson.")
RANDOM = re.compile(r"[.-]([A-Za-z0-9]{6}|[A-Za-z0-9]{10})$")  # as mktemp ends its names
LOCKS = {  # folder a builder makes while it runs: the builder
    "build/mesa-venus-guest*.lock": "build-venus-guest",
    "build/neptune-arm64ec*.lock": "build-neptune-guest",
    "build/virgl-cgl*.lock": "build-virgl-cgl-host",
    "results/*/cgl-build.lock": "build-virgl-cgl-host",
}


def git(repo: Path, *arguments: str) -> bytes:
    environment = {**os.environ, "GIT_OPTIONAL_LOCKS": "0"}
    return subprocess.run(["git", "-C", str(repo), *arguments], check=True, capture_output=True, env=environment).stdout


def changes(repo: Path) -> dict[Path, tuple[bool, list[str]]]:
    """Each repository with changes, submodules included: are tracked files changed, and its new files."""
    found, tracked, new = {}, False, []
    rows = iter(git(repo, "status", "--porcelain", "-z", "--no-renames", "--untracked-files=all",
                    "--ignore-submodules=none").split(b"\0"))
    for row in rows:
        if not row:
            continue
        name = os.fsdecode(row[3:])
        if row[:2] == b"??":
            new.append(name)
        elif (repo / name / ".git").exists():
            found |= changes(repo / name)
        else:
            tracked = True
    if tracked or new:
        found[repo] = (tracked, new)
    return found


def marker(source: Path) -> Path:
    return source / ".git" / MARKER


def journal(cache: Path) -> Path:
    return cache / "build.journal"


def begin(source: Path) -> None:
    known = {str(repo.relative_to(source)): new for repo, (_, new) in changes(source).items()}
    with marker(source).open("w") as stream:
        json.dump(known, stream)
        stream.flush()
        os.fsync(stream.fileno())


def end(source: Path) -> None:
    if git(source, "status", "--porcelain", "--untracked-files=no", "--ignore-submodules=none"):
        print(f"{source} still has patches; the next build puts it back", file=sys.stderr)
    else:
        marker(source).unlink(missing_ok=True)


def put_back(source: Path) -> None:
    """Undo a half-finished patch series. What was there is kept beside the checkout."""
    known = json.loads(marker(source).read_text() or "{}")
    for folder, names, files in os.walk(source / ".git"):
        names[:] = [name for name in names if name not in ("objects", "refs", "logs")]
        if "index.lock" in files:
            Path(folder, "index.lock").unlink()
    kept, found = None, changes(source)
    for repo in found:
        if not Path(os.fsdecode(git(repo, "rev-parse", "--absolute-git-dir").strip())).resolve().is_relative_to(source.resolve()):
            raise ValueError(f"{repo} belongs to another checkout")
    for repo, (tracked, new) in found.items():
        name = str(repo.relative_to(source))
        new = [path for path in new if path not in known.get(name, [])]
        if not tracked and not new:
            continue
        kept = kept or Path(tempfile.mkdtemp(prefix=f"{source.name}.interrupted-{time.strftime('%Y%m%d')}-", dir=source.parent))
        place = kept / name
        place.mkdir(parents=True, exist_ok=True)
        for path in new:
            (place / path).parent.mkdir(parents=True, exist_ok=True)
            (repo / path).rename(place / path)
        if tracked:
            with (place / "changes.patch").open("ab") as stream:
                stream.write(git(repo, "diff", "HEAD", "--binary", "--no-ext-diff", "--no-textconv", "--ignore-submodules=all"))
            git(repo, "reset", "-q", "--hard", "HEAD")
    marker(source).unlink()
    print(f"put back {source}, which a stopped build had half patched" + (f"; its changes are in {kept}" if kept else ""),
          file=sys.stderr)


def inside(path: Path, *folders: Path) -> bool:
    """Is `path` in one of `folders`, links followed? A linked folder belongs to another .cache."""
    return any(path.parent.resolve().is_relative_to(folder.resolve()) for folder in folders)


def header(cache: Path, name: str) -> str:
    return f"cache\t{cache.resolve()}\t{(cache / 'build.lock').stat().st_ino}\t{name}\n"


def entries(cache: Path) -> tuple[str, list[Path]]:
    """The last build's name and its temporary paths; nothing if the list is not this folder's own."""
    try:
        lines = journal(cache).read_text(errors="surrogateescape").splitlines(keepends=True)
    except FileNotFoundError:
        return "", []
    name = lines[0].rstrip("\n").rpartition("\t")[2] if lines else ""
    if not name or lines[0] != header(cache, name):
        return "", []
    paths = [Path(line[len("temporary\t"):-1]) for line in lines[1:] if line.startswith("temporary\t/") and line.endswith("\n")]
    return name, [path for path in dict.fromkeys(paths) if RANDOM.search(path.name)
                  and inside(path, cache, Path("/tmp"), Path(tempfile.gettempdir()))]


def temporary(cache: Path) -> list[Path]:
    return [path for path in entries(cache)[1] if os.path.lexists(path)
            and not path.name.startswith(KEPT) and ".previous." not in path.name]


def patched(cache: Path) -> list[Path]:
    return [path.parents[1] for path in sorted(cache.glob(f"upstream/*/.git/{MARKER}")) if inside(path, cache)]


def left(cache: Path) -> list[str]:
    return [str(path) for path in temporary(cache) + patched(cache)]


def remove(path: Path) -> None:
    if subprocess.run(["rm", "-rf", "--", str(path)], capture_output=True).returncode:
        subprocess.run(["chmod", "-R", "u+rwX", str(path)], capture_output=True)  # folders without write permission
        subprocess.run(["rm", "-rf", "--", str(path)], check=True, capture_output=True)


def stop_containers(name: str) -> None:
    """End what runs in containers of the build `name`; a container outlives a killed client."""
    try:
        running = subprocess.run(["docker", "ps", "-q", "--filter", f"label=portwyn.build={name}"],
                                 capture_output=True, text=True, timeout=30).stdout.split()
        if running:
            subprocess.run(["docker", "stop", "-t", "10", *running], capture_output=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired):
        pass


def clear(cache: Path, name: str) -> None:
    """Called by the build `name`, which holds the lock: the last build has ended."""
    failed = []
    if last := entries(cache)[0]:
        stop_containers(last)
    for path in temporary(cache):
        try:
            remove(path)
            print(f"removed {path}, left by a stopped build", file=sys.stderr)
        except (OSError, subprocess.CalledProcessError) as error:
            failed.append(f"temporary\t{path}\n")
            print(f"could not remove {path}: {error}", file=sys.stderr)
    for source in patched(cache):
        try:
            put_back(source)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            print(f"could not put back {source}: {error}", file=sys.stderr)
    journal(cache).write_text(header(cache, name) + "".join(failed), errors="surrogateescape")
    locks = {path: builder for pattern, builder in LOCKS.items() for path in cache.glob(pattern)
             if path.is_dir() and inside(path, cache)}
    if locks:
        # "sh -eu .../build-venus-guest": the script is one of the first words.
        running = {Path(word).name for line in subprocess.run(["ps", "-axo", "command="], capture_output=True, text=True)
                   .stdout.splitlines() for word in line.split()[:3]}
        for path, builder in locks.items():
            if builder not in running:
                try:
                    path.rmdir()
                    print(f"removed {path}, left by a stopped build", file=sys.stderr)
                except OSError:
                    pass  # not empty: not the builder's


def main() -> int:
    if len(sys.argv) != 3 or sys.argv[1] not in ("begin", "end"):
        raise SystemExit(__doc__)
    {"begin": begin, "end": end}[sys.argv[1]](Path(sys.argv[2]).resolve())
    return 0


if __name__ == "__main__":
    sys.exit(main())
