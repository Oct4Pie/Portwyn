#!/usr/bin/env python3
"""Local helpers for tag releases. No command creates a repository or release.

Runtime cache identities include recipes, source pins, patches, trust and the
selected profile. Only successful component outputs enter caches; build trees,
Docker layers, private SDKs and signing credentials never enter them.
"""
from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import time

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / "build"
PROFILE = "mesa-26.2-stable;proton=exp11-candidate;desktop-zink=1;cursor-disable-fix=1"
TAG = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(alpha|beta)\.(0|[1-9][0-9]*))?")
COMPONENTS = {
    "filesystem": (["scripts/build/guest/build-ext4-tools-linux"], ["build/runtime/ext4-tools"]),
    "kernel": (["scripts/build/guest/build-linux-4k"], ["build/boot/linux-6.18.70-4k", "build/upstream/linux-6.18.70.tar.xz"]),
    "fex": (["scripts/build/guest/build-fex-guest"], ["build/runtime/fex"]),
    "proton": (["scripts/build-proton-guest", "scripts/build/guest/build-proton-media",
                "scripts/build/guest/build-proton-media-plugins", "scripts/build/guest/build-proton-media-wine",
                "scripts/build/guest/build-native-media", "scripts/build/probe/build-native-media-probes"],
               ["build/runtime/proton-arm64", "build/runtime/proton-media-4.4.9",
                "build/runtime/proton-media-plugins", "build/runtime/proton-media-wine",
                "build/runtime/native-media-7.1.3", "build/runtime/native-media-8.0.1",
                "build/runtime/native-media-probes"]),
    "neptune": (["scripts/build/guest/build-neptune-guest"], ["build/runtime/neptune-arm64ec", "build/runtime/neptune-pe32"]),
    "mesa": (["scripts/build/guest/build-venus-guest", "scripts/build/guest/build-zink-guest"],
             ["build/runtime/venus-guest-stable", "build/runtime/zink-stable-1-guest"]),
    "tools": (["scripts/build/probe/build-d3d11-smoke", "scripts/build/probe/build-d3d12-smoke", "scripts/build/probe/build-device-smoke",
               "scripts/build/guest/build-legacy-compat", "scripts/build/guest/build-dxvk-compat", "scripts/build/guest/build-earlyoom",
               "scripts/build/probe/build-media-probes"],
              ["build/runtime/d3d11-smoke", "build/runtime/d3d12-smoke", "build/runtime/device-smoke",
               "build/runtime/legacy-compat", "build/runtime/dxvk-compat", "build/runtime/earlyoom",
               "build/runtime/media-probes"]),
    "prewarm": (["scripts/build/guest/build-prewarm-guest"], ["build/runtime/prewarm"]),
    "initrd": (["scripts/build/guest/build-runtime-initrd"], ["build/boot/alpine-3.24.2/initramfs-portwyn"]),
    "x86-rootfs": (["scripts/build/guest/build-x86-rootfs"], ["build/runtime/x86-rootfs"]),
}
ASSEMBLY_COMPONENTS = set(COMPONENTS)


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


def digest(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def tag_info(tag):
    match = TAG.fullmatch(tag)
    if not match:
        raise ValueError("use vMAJOR.MINOR.PATCH[-alpha.N|-beta.N], without leading zeroes")
    major, minor, patch, channel, serial = match.groups()
    if any(int(number) > 2**64 - 1 for number in (major, minor, patch)):
        raise ValueError("release version exceeds SemVer integer range")
    return {"tag": tag, "version": tag[1:], "channel": channel or "stable",
            "prerelease": bool(channel),
            "precedence": [int(major), int(minor), int(patch),
                           {"alpha": 0, "beta": 1, None: 2}[channel], int(serial or 0)]}


def runtime_inputs():
    # Conservative by design: additions and deletions also invalidate the
    # identity. Host-only sources and app UI changes do not rebuild Linux.
    names = run("git", "ls-files", "-z", cwd=ROOT, capture_output=True).stdout.decode().split("\0")
    selected = {}
    for name in sorted(filter(None, names)):
        if (name.startswith(("config/macos/", "config/prerelease-settings", "patches/kosmickrisp/",
                             "patches/moltenvk/", "patches/virglrenderer/", "patches/dxmt/",
                             "patches/kosmickrisp.toml", "patches/moltenvk.toml", "patches/virglrenderer.toml",
                             "patches/dxmt.toml"))
                or name in {"config/github-host-toolchains.json", "config/dmg-requirements.txt",
                            "config/portwyn-vmm.entitlements", "tools/release/github_macos.py", "tools/release/macos_distribution.py"}
                or (name.startswith("scripts/") and any(word in Path(name).name for word in
                    ("host", "kosmickrisp", "macos", "dmg", "user-test-app", "overview-preview")))):
            continue
        if name.startswith("tools/fixtures/"):
            continue
        if (name.startswith(("guest/", "patches/", "config/", "scripts/", "tools/", "vendor/",
                             "docs/third-party/xalia/", "crates/portwyn-agent/", "crates/portwyn-probe/", "crates/portwyn-core/",
                             "crates/portwyn-protocol/"))
                or name in {"Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".github/workflows/runtime-build.yml"}):
            if (name.startswith(("tools/tests/", "tools/tests_integration/"))
                    and not name.startswith(("tools/tests/fixtures/media/", "tools/tests/media/"))):
                continue
            path = ROOT / name
            if path.is_file():
                selected[name] = digest(path)
    trust = os.environ.get("PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY", "")
    key_file = os.environ.get("PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH")
    if key_file:
        trust = Path(key_file).read_text().strip()
    payload = {"schema_version": 1, "profile": PROFILE, "files": selected,
               "release_inputs_sha256": os.environ.get("PORTWYN_RELEASE_INPUTS_SHA256", ""),
               "public_key": trust.strip(),
               "key_id": os.environ.get("PORTWYN_RUNTIME_MANIFEST_KEY_ID", "")}
    payload["sha256"] = hashlib.sha256(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    return payload


def inventory(paths):
    result = {}
    for name in paths:
        root = ROOT / name
        if not root.exists():
            raise ValueError("missing component output: " + name)
        entries = [root] if root.is_file() else sorted(root.rglob("*"))
        for path in entries:
            relative = path.relative_to(ROOT).as_posix()
            if path.is_symlink():
                target = os.readlink(path)
                if not path.resolve().is_relative_to(ROOT):
                    raise ValueError("component symlink leaves checkout: " + relative)
                result[relative] = {"link": target}
            elif path.is_file():
                result[relative] = {"sha256": digest(path), "mode": path.stat().st_mode & 0o777}
    return result


def component_key(name):
    dependencies = {
        "kernel": ["scripts/build/guest/build-linux-4k", "tools/containers/linux-kernel-builder/*"],
        "fex": ["scripts/build/guest/build-fex-guest", "tools/containers/fex-builder.Dockerfile", "patches/fex/*", "patches/fex.toml"],
        "proton": ["scripts/build-proton*", "scripts/build/guest/build-proton*", "scripts/build/guest/build-native-media*", "tools/tests/media/native_media_reader.c", "tools/tests/media/native_media_output.h", "tools/tests/media/legacy_media_reader.c",
                   "tools/containers/linux-games-builder.Dockerfile", "tools/containers/debian-trixie.sources",
                   "patches/proton/*", "patches/fex/*", "patches/gstreamer/*", "patches/ffmpeg/*", "patches/dav1d/*",
                   "patches/proton.toml", "patches/fex.toml", "patches/gstreamer.toml", "patches/ffmpeg.toml", "patches/dav1d.toml",
                   "tools/build/proton_notices.py", "docs/third-party/xalia/*"],
        "neptune": ["scripts/build/guest/build-neptune-guest", "tools/containers/neptune*", "patches/neptune/*", "patches/neptune.toml"],
        "mesa": ["scripts/build/guest/build-venus-guest", "scripts/build/guest/build-zink-guest", "patches/mesa/*", "patches/mesa.toml",
                 "tools/containers/venus-guest-builder.Dockerfile", "config/guest-mesa-stable.env"],
        "filesystem": ["scripts/build/guest/build-ext4-tools-linux", "config/ext4-tools-host.lock.toml"],
        "initrd": ["scripts/build/guest/build-runtime-initrd", "scripts/lib/build-initrd", "tools/release/github_release.py"],
        "prewarm": ["scripts/build/guest/build-prewarm-guest", "tools/*", "guest/runtime/steam-compat/*"],
        "tools": ["scripts/build-*", "scripts/build/*/build-*", "tools/*", "tools/tests/media/windows_media_reader.c",
                  "tools/tests/media/windows_directshow_player.c", "tools/tests/media/windows_d3d12_features.c",
                  "tools/tests/media/windows_audio_player.c", "tools/tests/media/windows_mf_av_player.c", "patches/dxvk/*",
                  "patches/dxvk.toml"],
        "x86-rootfs": ["scripts/build/guest/build-x86-rootfs", "tools/containers/runtime-x86_64.Dockerfile"],
    }[name]
    dependencies += ["scripts/lib/*", "tools/release/github_build.py", "tools/containers/debian*.sources", "tools/lib/patch_manifest.py"]
    inputs = {path: sha for path, sha in runtime_inputs()["files"].items()
              if any(fnmatch.fnmatchcase(path, pattern) for pattern in dependencies)}
    if name == "initrd":
        inputs["release_inputs_sha256"] = os.environ.get("PORTWYN_RELEASE_INPUTS_SHA256", "")
    return hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()


def pack_component(name, output):
    paths = COMPONENTS[name][1]
    receipt = {"schema_version": 1, "component": name,
               "inputs": component_key(name), "files": inventory(paths)}
    receipt_path = CACHE / "github/receipts" / (name + ".json")
    receipt_path.parent.mkdir(parents=True, exist_ok=True)
    receipt_path.write_text(json.dumps(receipt, sort_keys=True) + "\n")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(output, "x:gz", compresslevel=3) as archive:
        for relative in [*paths, receipt_path.relative_to(ROOT).as_posix()]:
            archive.add(ROOT / relative, arcname=relative)
        metrics = CACHE / "github/metrics" / (name + ".json")
        if metrics.is_file():
            archive.add(metrics, arcname=metrics.relative_to(ROOT).as_posix())


def unpack_component(path):
    # Python's data filter rejects path traversal and links out of destination.
    with tarfile.open(path, "r:gz") as archive:
        for entry in archive.getmembers():
            if not entry.name.startswith("build/"):
                raise ValueError("component archive includes a non-cache path")
        archive.extractall(ROOT, filter="data")


def verify_components():
    for name in sorted(ASSEMBLY_COMPONENTS):
        receipt = json.loads((CACHE / "github/receipts" / (name + ".json")).read_text())
        if receipt["component"] != name or receipt["inputs"] != component_key(name):
            raise ValueError("stale component: " + name)
        if receipt["files"] != inventory(COMPONENTS[name][1]):
            raise ValueError("component hash mismatch: " + name)


def build_component(name):
    expected = "x86_64" if name == "x86-rootfs" else "aarch64"
    if run("uname", "-m", capture_output=True, text=True).stdout.strip() != expected:
        raise ValueError("component requires native " + expected)
    before = shutil.disk_usage(ROOT).free
    required = (32 if name == "proton" else 8) * 1024**3
    if before < required:
        raise ValueError(f"{name} requires {required // 1024**3} GiB free after runner cleanup; available {before // 1024**3} GiB")
    started = time.monotonic()
    env = dict(os.environ, PORTWYN_VENUS_VARIANT="mesa-26.2-stable", PORTWYN_VENUS_DESKTOP_WSI="1",
               PORTWYN_ZINK_MESA_VARIANT="mesa-26.2-stable", PORTWYN_ZINK_DESKTOP="1",
               PORTWYN_ZINK_DESKTOP_SHADOW="1", PORTWYN_BUILD_JOBS=os.environ.get("PORTWYN_BUILD_JOBS", "2"))
    for recipe in COMPONENTS[name][0]:
        run(ROOT / recipe, cwd=ROOT, env=env)
    metrics = CACHE / "github/metrics" / (name + ".json")
    metrics.parent.mkdir(parents=True, exist_ok=True)
    metrics.write_text(json.dumps({"component": name, "elapsed_seconds": time.monotonic() - started,
        "free_bytes_before": before, "free_bytes_after": shutil.disk_usage(ROOT).free}) + "\n")


def source_archive(output):
    # This archive is the Portwyn source. Corresponding upstream sources are a
    # separate required release input; a source receipt is never a source offer.
    require_clean_checkout()
    run("git", "archive", "--format=tar.gz", "--prefix=portwyn/", "-o", output, "HEAD", cwd=ROOT)


def require_clean_checkout():
    top = Path(run("git", "rev-parse", "--show-toplevel", cwd=ROOT,
                   capture_output=True, text=True).stdout.strip()).resolve()
    if top != ROOT.resolve():
        raise ValueError("release checkout cannot inherit a parent Git repository")
    if run("git", "status", "--porcelain", "--untracked-files=all", cwd=ROOT,
           capture_output=True, text=True).stdout.strip():
        raise ValueError("release archives must be made from a clean checkout")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["plan", "inputs", "check-inputs", "component-key", "build", "pack", "unpack",
                                          "verify-components", "source", "space"])
    parser.add_argument("--minimum-gib", type=int, default=0)
    parser.add_argument("--tag")
    parser.add_argument("--component", choices=COMPONENTS)
    parser.add_argument("--path", type=Path)
    args = parser.parse_args()
    if args.command == "plan":
        info = tag_info(args.tag)
        if os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch" and info["channel"] != "alpha":
            raise ValueError("manual builds may only use alpha tags")
        print(json.dumps(info))
    elif args.command == "inputs":
        print(json.dumps(runtime_inputs(), indent=2))
    elif args.command == "check-inputs":
        if runtime_inputs()["sha256"] != os.environ["EXPECTED_RUNTIME_INPUT_HASH"]:
            raise ValueError("runtime inputs changed after release approval")
    elif args.command == "component-key":
        print(component_key(args.component))
    elif args.command == "build":
        build_component(args.component)
    elif args.command == "pack":
        pack_component(args.component, args.path)
    elif args.command == "unpack":
        unpack_component(args.path)
    elif args.command == "verify-components":
        verify_components()
    elif args.command == "source":
        source_archive(args.path)
    elif args.command == "space":
        free = shutil.disk_usage(ROOT).free // 1024**3
        print(f"{free} GiB free")
        if free < args.minimum_gib:
            raise SystemExit(f"needs {args.minimum_gib} GiB free")


if __name__ == "__main__":
    main()
