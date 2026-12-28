"""KosmicKrisp files the way the build has them: applied patches on the tools copy."""
import os
from pathlib import Path
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[3]


def patched_files(names, tree, root=ROOT):
    """Write each file in `names` (Mesa path to starting file, or None) below `tree`."""
    tree = Path(tree)
    for name, start in names.items():
        path = tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if start:
            path.write_bytes((root / start).read_bytes())
    manifest = tomllib.loads((root / "patches/kosmickrisp.toml").read_text())
    builder = (root / "scripts/build/host/build-kosmickrisp-host").read_text()

    def position(patch):
        variable = patch["use"][0]["var"]
        for text in (f' apply "${variable}"', f' "${variable}"'):
            if text in builder:
                return builder.index(text)
        raise RuntimeError(f"{patch['file']} is not in the builder")

    # Outside a repository, so git takes the paths as they are.
    environment = dict(os.environ, GIT_CEILING_DIRECTORIES=str(tree.resolve().parent))
    applied = [p for p in manifest["patch"] if p["state"] == "applied"]
    for patch in (p["file"] for p in sorted(applied, key=position)):
        path = root / "patches/kosmickrisp" / patch
        if not any(f"+++ b/{name}" in path.read_text() for name in names):
            continue
        done = subprocess.run(["git", "apply", *(f"--include={name}" for name in names), str(path)],
                              cwd=tree, env=environment, capture_output=True, text=True, timeout=15)
        if done.returncode:
            raise RuntimeError(f"{patch}: {done.stderr}")
    return tree
