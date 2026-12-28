"""Verify finished Proton media components without a Wine compiler tree."""

import argparse
import hashlib
from pathlib import Path
import subprocess

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib import patch_identity


# Receipts made before the builders moved to scripts/build/guest/ hash the
# recipe with its old repository-root line.
MOVED_ROOT = (b'"$(dirname -- "$0")/../../.."', b'"$(dirname -- "$0")/.."')


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def recipe_digests(path: Path) -> set[str]:
    """The recipe's digest, and its digest with the pre-move root line."""
    data = path.read_bytes()
    return {hashlib.sha256(data).hexdigest(), hashlib.sha256(data.replace(*MOVED_ROOT, 1)).hexdigest()}


def records(path: Path) -> dict[str, str]:
    return dict(line.split("=", 1) for line in path.read_text().splitlines() if "=" in line)


def verify(root: Path, proton: Path, repo: Path) -> None:
    paired = records(proton / "build.lock")
    for name, builder in (("ffmpeg", "build-proton-media"),
                          ("plugins", "build-proton-media-plugins"),
                          ("wine", "build-proton-media-wine")):
        component = root / name
        lock = records(component / "build.lock")
        recipe = repo / "scripts/build/guest" / builder
        if lock.get("builder_sha256") not in recipe_digests(recipe):
            raise ValueError(f"{name}: stale builder receipt")
        if digest(component / "source" / builder) != lock["builder_sha256"]:
            raise ValueError(f"{name}: archived recipe differs")
        if lock.get("sdk") != paired["sdk_image"]:
            raise ValueError(f"{name}: SDK differs from Proton")
        if name == "wine" and lock.get("wine_revision") != paired["wine_revision"]:
            raise ValueError("wine: source revision differs from Proton")
        if name == "plugins":
            source = repo / "build/upstream/proton/gstreamer"
            revision = subprocess.check_output(
                ["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip()
            if lock.get("gstreamer_revision") != revision:
                raise ValueError("plugins: source revision differs from Proton")
        patches = []
        if name == "wine":
            patches = [next((repo / "patches/proton").glob(number + "-*.patch"))
                       for number in ("0015", "0016", "0017", "0019", "0020", "0021", "0024")]
        else:
            project = "gstreamer" if name == "plugins" else "ffmpeg"
            patches = list((repo / "patches" / project).glob("*.patch"))
        for patch in patches:
            if patch_identity.sha256(component / "source" / patch.name) != patch_identity.sha256(patch):
                raise ValueError(f"{name}: stale patch {patch.name}")
        subprocess.run(["shasum", "-a", "256", "-c", "artifacts.sha256"],
                       cwd=component, check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--proton", type=Path, required=True)
    args = parser.parse_args()
    verify(args.root.resolve(), args.proton.resolve(), Path(__file__).resolve().parents[2])
