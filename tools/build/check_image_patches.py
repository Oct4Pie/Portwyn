#!/usr/bin/env python3
"""Apply the patches that Docker applies in a build, to the same pinned sources.

The runtime Dockerfiles and the kernel builder give the patches, their order and
the archives with their hashes. Desktop archives are looked up by hash in
--sources; --download fetches missing ones. The kernel builder keeps its own
archive. A missing archive leaves its series unchecked. --addresses also tries the
downloads of every image step that Docker would run again.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import hashlib
import io
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.build.check_patch_series import touched

ROOT = Path(__file__).resolve().parents[2]
RUNTIME = "tools/containers/runtime-arm64.Dockerfile"
DESKTOP = "tools/desktop/labwc-capture-candidate.Dockerfile"
EARLYOOM = "tools/desktop/earlyoom/Dockerfile"
MEDIA = "tools/containers/debian-media-packages.lock.json"
SNAPSHOT = "tools/containers/debian-trixie.sources"
KERNEL = "scripts/build/guest/build-linux-4k"
KERNEL_PATCHES = "tools/containers/linux-kernel-builder"
# Dockerfile, how its patch names start, the folder they are in, and the archive in it.
SERIES = {
    "plank": (RUNTIME, "plank-", "tools/desktop", None),
    "wlroots 0.19": (RUNTIME, "wlroots-", "tools/desktop", "wlroots-0.19.0.tar.gz"),
    "labwc 0.9": (RUNTIME, "labwc-", "tools/desktop", "labwc/archive/refs/tags/0.9.8.tar.gz"),
    "sfwbar": (RUNTIME, "sfwbar-", "tools/desktop", "sfwbar/archive/"),
    "xwayland": (RUNTIME, "xwayland-", "tools/desktop", "xwayland_24.1.15.orig.tar.xz"),
    "pipewire": (RUNTIME, "pipewire-", "tools/desktop", "pipewire_1.4.2.orig.tar.bz2"),
    "wlroots 0.20": (DESKTOP, "0", "patches/wlroots", "wlroots-0.20.3.tar.gz"),
    "labwc capture": (DESKTOP, "labwc-", "tools/desktop", "labwc/labwc/tar.gz/"),
}
# `apt-get source` checks these itself, so the Dockerfile has no hash for them.
PLANK = (("plank_0.11.89.orig.tar.xz", "a662a46eaeffbd40661d1f36abd2589f7a98baef4b918876b872047b7ca59d9d"),
         ("plank_0.11.89-6.debian.tar.xz", "2efd4f30a371ad83590bc96d8c3cbfc497f65cd1db94d7b092b7ffe852e36d60"))


class Missing(Exception):
    pass


def applied(text: str) -> list[str]:
    return re.findall(r"\bpatch (?:--fuzz=0 )?-p1 < \S*?([\w.-]+\.patch)", text)


def archive(text: str, part: str) -> tuple[str, str]:
    """URL and hash: the Nth archive downloaded in a RUN has the Nth hash checked there."""
    for run in re.split(r"(?m)^(?=[A-Z]+ )", text):
        urls = re.findall(r"curl [^\n]*?(https://\S+)", run)
        hashes = re.findall(r"\b([0-9a-f]{64})  ?\S", run)
        for url, digest in zip(urls, hashes):
            if part in url and len(urls) == len(hashes):
                return url, digest
    raise ValueError(f"no pinned archive matches {part}")


def plank(root: Path) -> list[tuple[str, str]]:
    base = re.search(r"\bhttps?://(snapshot\.debian\.org/archive/debian/\w+)", (root / SNAPSHOT).read_text())[1]
    return [(f"https://{base}/pool/main/p/plank/{name}", digest) for name, digest in PLANK]


def fetch(url: str, digest: str, folder: Path, download: bool) -> bytes:
    path = folder / digest
    if not path.is_file():
        if not download:
            raise Missing(f"not checked, {url} is not in {folder}")
        data = subprocess.run(["curl", "-fsSL", "--retry", "2", "--max-time", "120", url],
                              check=True, capture_output=True).stdout
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"{url} has another hash than its pin")
        folder.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"{path} is damaged")
    return data


def unpack(data: bytes, target: Path, strip: int, only: list[str] | None = None) -> None:
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for member in tar:
            parts = Path(member.name).parts[strip:]
            if member.isfile() and parts and ".." not in parts and (only is None or "/".join(parts) in only):
                path = target.joinpath(*parts)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(tar.extractfile(member).read())


def apply(patches: list[Path], tree: Path) -> int:
    if not patches:
        raise ValueError("no patches found")
    for patch in patches:
        # Docker has GNU patch. macOS patch, and git apply without --unidiff-zero,
        # refuse a moved hunk that ends without context.
        result = subprocess.run(["git", "apply", "--unidiff-zero", patch.resolve()], cwd=tree,
                                env={**os.environ, "GIT_CEILING_DIRECTORIES": str(tree.parent)},
                                capture_output=True, text=True)
        if result.returncode:
            raise ValueError(f"{patch.name} does not apply: {(result.stdout + result.stderr).strip()}")
    return len(patches)


def kernel(root: Path = ROOT) -> int:
    builder, inside = ((root / name).read_text() for name in (KERNEL, f"{KERNEL_PATCHES}/build.sh"))
    version, digest = (re.search(rf"(?m)^{name}=(\S+)$", builder)[1] for name in ("version", "expected"))
    patches = [root / KERNEL_PATCHES / f"{name}.patch"
               for name in re.search(r"(?m)^patches='([^']+)'$", inside)[1].split()]
    archive = root / f"build/upstream/linux-{version}.tar.xz"
    if not archive.is_file():
        raise Missing(f"not checked, {archive} is missing")
    data = archive.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"{archive} is damaged")
    with tempfile.TemporaryDirectory(prefix="portwyn-kernel-") as directory:
        tree = Path(directory).resolve()
        unpack(data, tree, 1, touched(patches))
        return apply(patches, tree)


def check(name: str, sources: Path, download: bool = False, root: Path = ROOT) -> int:
    dockerfile, prefix, folder, part = SERIES[name]
    text = (root / dockerfile).read_text()
    patches = [root / folder / patch for patch in applied(text) if patch.startswith(prefix)]
    with tempfile.TemporaryDirectory(prefix="portwyn-image-") as directory:
        tree = Path(directory).resolve()
        if part:
            unpack(fetch(*archive(text, part), sources, download), tree, 1)
        else:
            upstream, debian = (fetch(*item, sources, download) for item in plank(root))
            unpack(upstream, tree, 1)
            unpack(debian, tree, 0)
            series = (tree / "debian/patches/series").read_text().split("\n")
            patches = [tree / "debian/patches" / line for line in series
                       if line.strip() and not line.startswith("#")] + patches
        return apply(patches, tree)


def docker_steps() -> list[tuple[str, float]]:
    """Text and time of every step result that Docker keeps; none if it can't say."""
    result = subprocess.run(["docker", "buildx", "du", "--verbose"], capture_output=True, text=True)
    steps = []
    for record in result.stdout.split("\n\n"):
        fields = dict(line.split(":", 1) for line in record.splitlines() if ":" in line)
        created = re.match(r"\s*(\S+ \d+:\d+:\d+)", fields.get("Created at", ""))
        if created:
            steps.append((" ".join(fields.get("Description", "").split()),
                          datetime.fromisoformat(f"{created[1]}+00:00").timestamp()))
    return steps


def downloads(kept: list[tuple[str, float]], root: Path = ROOT) -> tuple[list[str], int]:
    """The addresses Docker will read, and how many it has the files of already.

    It has them if this step and every earlier one of its stage ran after the files copied
    before them last changed. Docker compares contents, so this can only name too many.
    """
    media = json.loads((root / MEDIA).read_text())
    snapshot = f"https://snapshot.debian.org/archive/debian/{media['snapshot']}/"
    wanted, have, stages = [], 0, {}
    for dockerfile, context in ((RUNTIME, "tools"), (DESKTOP, "tools/desktop"), (EARLYOOM, "tools/desktop/earlyoom")):
        stage = None
        for step in re.split(r"(?m)^(?=[A-Z]+ )", (root / dockerfile).read_text()):
            step = re.sub(r"(?m)^\s*#.*\n|\\\n", "", step)
            kind, *words = step.split() or [""]
            if kind == "FROM":
                # The desktop image builds on the labwc-build stage, under another name.
                base = "labwc-build" if "LABWC_BUILD_BASE" in words[0] else words[0]
                current, changed = stages.get(base, (True, 0))
                stage = words[-1]
            elif kind == "COPY" and not words[0].startswith("--"):
                files = [root / context / name for name in words[:-1]]
                changed = max(changed, *(path.stat().st_mtime if path.exists() else math.inf for path in files))
            elif kind in ("RUN", "ADD"):
                text = " ".join(words)
                current = current and any(text in ran and created > changed for ran, created in kept)
                urls = re.findall(r"https://\S+", step) if kind == "ADD" or "curl " in step else []
                if "/tmp/install-media-debs.py" in step:
                    urls = [snapshot + row["Filename"] for row in media["packages"]]
                if current:
                    have += len(urls)
                else:
                    wanted += urls
            if stage:
                stages[stage] = current, changed
    return wanted, have


def addresses() -> str:
    wanted, have = downloads(docker_steps())
    with ThreadPoolExecutor(6) as pool:
        codes = pool.map(lambda url: subprocess.run(
            ["curl", "-fsIL", "--max-time", "30", "--retry", "2", "-o", "/dev/null", url]).returncode, wanted)
        lost = [url for url, code in zip(wanted, codes) if code]
    if lost:
        raise ValueError("cannot download " + ", ".join(lost))
    return f"{len(wanted)} addresses answer, Docker has the other {have}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--sources", type=Path, default=ROOT / "build/upstream/image-sources")
    parser.add_argument("--download", action="store_true")
    parser.add_argument("--addresses", action="store_true")
    args = parser.parse_args()
    failed = 0
    for name in (*SERIES, "kernel"):
        try:
            count = kernel() if name == "kernel" else check(name, args.sources, args.download)
            print(f"{name}: {count} patches apply")
        except Missing as error:
            print(f"{name}: {error}")
        except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
            print(f"{name}: {error}", file=sys.stderr)
            failed = 1
    if args.addresses:
        try:
            print(f"image downloads: {addresses()}")
        except (OSError, ValueError) as error:
            print(f"image downloads: {error}", file=sys.stderr)
            failed = 1
    return failed


if __name__ == "__main__":
    sys.exit(main())
