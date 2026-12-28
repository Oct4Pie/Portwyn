"""Compare the source archives of a release with the versions its builders pin.

Each row names a part of source-delivery.json, the builder that pins it and the
pattern of the pin. A pattern that finds nothing fails, so a changed builder
can't switch its check off. The patches come from the archive of build recipes,
portwyn-recipes-<commit>.tar.zst, which must hold the same bytes as this tree.
"""
from __future__ import annotations

import hashlib
from pathlib import Path
import re
import subprocess
import tarfile

from tools.release import sdk_capture_sources

HOST = "scripts/build/host/build-"
GUEST = "scripts/build/guest/build-"
DOCKER = "tools/containers/runtime-arm64.Dockerfile"
CAPTURE = "tools/desktop/labwc-capture-candidate.Dockerfile"
PATCH_FOLDERS = ("patches", "tools/desktop", "tools/containers", "tools/tests")
HEX = "([0-9a-f]{40})"
PINS = (
    ("proton-sysprof-capture", sdk_capture_sources.PIN, r'^  "version": "([^"]+)",$'),
    ("linux", GUEST + "linux-4k", r"^version=(\S+)$"),
    ("debian-arm64-guest", "tools/containers/debian-trixie.sources", r"^URIs: \S*/(\d{8}T\d{6}Z)/?$"),
    ("labwc", DOCKER, r"labwc-(\d[\d.]*\d)\.tar\.gz"),
    ("desktop-labwc", CAPTURE, r"/labwc/tar\.gz/" + HEX),
    ("wlroots", DOCKER, r"wlroots-(\d[\d.]*\d)\.tar\.gz"),
    ("desktop-wlroots", CAPTURE, r"wlroots-(\d[\d.]*\d)\.tar\.gz"),
    ("xwayland", DOCKER, r"xwayland_(\d[\d.]*\d)\.orig\.tar"),
    ("pipewire", DOCKER, r"pipewire_(\d[\d.]*\d)\.orig\.tar"),
    ("sfwbar", DOCKER, r"sfwbar/archive/" + HEX),
    ("proton", "scripts/build-proton-guest", r"(?s)exp11-candidate\).*?revision=" + HEX),
    ("proton-media", GUEST + "proton-media", r"ffmpeg-(\d[\d.]*\d)\.tar"),
    ("proton-media", GUEST + "proton-media", r"^revision=" + HEX),
    ("proton-media-plugins", GUEST + "proton-media-plugins", r"^revision=" + HEX),
    ("proton-media-wine", GUEST + "proton-media-wine", r"(?s)exp11.*?revision=" + HEX),
    ("proton-fex", GUEST + "fex-guest", r"(?s)exp11.*?\n\s+revision=" + HEX),
    ("mesa-guest", "config/guest-mesa-stable.env", r"^guest_mesa_stable_revision=" + HEX),
    ("neptune", GUEST + "neptune-guest", r"^mesa_revision=" + HEX),
    ("dxmt-host", HOST + "dxmt-host", r"^revision=" + HEX),
    ("glib", HOST + "glib-host", r"^version=(\S+)$"),
    ("host-permissive", HOST + "slirp-host", r"^version=(\S+)$"),
    ("host-permissive", HOST + "pcre2-host", r"^version=(\S+)$"),
    ("host-permissive", HOST + "xz-host", r"^version=(\S+)$"),
)


def pins(root: Path) -> list[tuple[str, str, str]]:
    found = []
    for part, name, pattern in PINS:
        values = sorted(set(re.findall(pattern, (root / name).read_text(), re.M)))
        if not values:
            raise ValueError(f"{name}: no version found for {part}; update tools/release/source_pins.py")
        found += [(part, value, name) for value in values]
    return found


def differences(delivery: dict, root: Path) -> list[str]:
    parts = {row.get("id"): " ".join(str(row.get(key)) for key in ("revision", "archive")) + " "
             for row in delivery.get("components", [])}
    problems = []
    for part, value, name in pins(root):
        if part not in parts:
            problems.append(f"{part}: missing, {name} uses {value}")
        elif not re.search(r"(?<![\w.])v?" + re.escape(value) + r"(?!\w|\.\d)", parts[part]):
            problems.append(f"{part}: archive has {parts[part].split(' ', 1)[0]}, {name} uses {value}")
    return problems


def tree_patches(root: Path) -> dict[str, str]:
    return {path.relative_to(root).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
            for folder in PATCH_FOLDERS for path in (root / folder).rglob("*.patch")}


def archive_patches(archive: Path) -> dict[str, str]:
    found = {}
    duplicates = set()
    bad_members = set()
    expected_prefix = archive.name.removesuffix(".tar.zst")
    with subprocess.Popen(["zstd", "-dcq", str(archive)], stdout=subprocess.PIPE) as unpack:
        with tarfile.open(fileobj=unpack.stdout, mode="r|") as source:
            for member in source:
                prefix, _, name = member.name.partition("/")
                if member.name.endswith(".patch"):
                    if prefix != expected_prefix or not member.isfile() or not name:
                        bad_members.add(member.name)
                        continue
                    if name in found:
                        duplicates.add(name)
                    found[name] = hashlib.sha256(source.extractfile(member).read()).hexdigest()
        unpack.stdout.read()
    if unpack.returncode:
        raise ValueError(f"{archive.name}: zstd failed with status {unpack.returncode}")
    if bad_members:
        raise ValueError(f"{archive.name}: unexpected patch member type or root: " + ", ".join(sorted(bad_members)))
    if duplicates:
        raise ValueError(f"{archive.name}: duplicate patch paths: " + ", ".join(sorted(duplicates)))
    return found


def patch_differences(sources: Path, root: Path) -> list[str]:
    archives = sorted(sources.glob("portwyn-recipes-*.tar.zst"))
    if len(archives) != 1:
        return [f"patches: expected one portwyn-recipes-<commit>.tar.zst, found {len(archives)}"]
    packed = archive_patches(archives[0])
    expected = tree_patches(root)
    problems = [f"{name}: {'changed since' if name in packed else 'missing from'} {archives[0].name}"
                for name, value in sorted(expected.items()) if packed.get(name) != value]
    return problems + [f"{name}: unexpected in {archives[0].name}" for name in sorted(packed.keys() - expected.keys())]


def require_current(delivery: dict, root: Path, sources: Path) -> None:
    if problems := differences(delivery, root) + sdk_capture_sources.release_input_differences(delivery, root) + patch_differences(sources, root):
        raise ValueError("source archives are not the ones this release was built from:\n  " + "\n  ".join(problems))
