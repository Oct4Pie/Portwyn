"""build-zink-guest gets its header while it prepares, before the long steps."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from tools.tests.lib.own_repository import own_repository

ROOT = Path(__file__).resolve().parents[3]
BUILDER = "scripts/build/guest/build-zink-guest"
HEADER = b"wayland-egl-backend\n"
CURL = """#!/bin/sh
echo "$*" >> "$MAC/calls"
test ! -e "$MAC/offline" || exit 6
while test "$1" != -o; do shift; done
cp "$MAC/header" "$2"
"""
# The header's real hash belongs to a file that is not in the repository.
SHASUM = """#!/bin/sh
cmp -s "$MAC/good" "$3" && echo "67c2d417bed6020ce80ddc1c0e76eaf8f1f0e13b2103e9549188034324104824  $3" || echo "0  $3"
"""


class ZinkHeader(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.mac = Path(folder.name).resolve() / "mac"
        self.root = self.mac.parent / "portwyn"
        self.kept = self.root / "build/upstream/wayland-egl-backend-1.23.1.h"
        mesa = self.root / "build/upstream/mesa-guest-stable-20261009"
        mesa.mkdir(parents=True)
        self.git(mesa, "init", "-q")
        self.git(mesa, "commit", "-q", "--allow-empty", "-m", "pin")
        pin = self.git(mesa, "rev-parse", "HEAD").strip()
        names = ("vertex", "tc_map", "import_size", "frame_limit",
                 "finished_order", "range_copy", "swapchain_reference", "tcs_copy", "sync",
                 "gs_loop", "endless_wait", "zink_upstream", "swapchain_fixes", "mesa_upstream", "debug_options",
                 "slab", "desktop", "shadow")
        for path, text in {
            self.root / BUILDER: (ROOT / BUILDER).read_text(),
            self.root / "config/guest-mesa-stable.env": f"guest_mesa_stable_revision={pin}\nguest_mesa_stable_version=1\n",
            self.root / "tools/lib/patch_manifest.py": f"print({' '.join(f'{name}_patch=x' for name in names)!r})\n",
            self.root / "tools/build/check_patch_series.py": "",
            self.root / "tools/build/meson_packages.py": "",
            self.mac / "bin/curl": CURL, self.mac / "bin/shasum": SHASUM,
        }.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)
        (self.mac / "good").write_bytes(HEADER)
        (self.mac / "header").write_bytes(HEADER)

    def git(self, folder, *command):
        return subprocess.run(["git", "-C", folder, "-c", "user.name=t", "-c", "user.email=t@t", *command],
                              check=True, capture_output=True, text=True).stdout

    def prepare(self, code=0, desktop="1"):
        result = subprocess.run(["sh", self.root / BUILDER], capture_output=True, text=True, env={
            "PATH": f"{self.mac}/bin:{os.environ['PATH']}", "MAC": str(self.mac), "PORTWYN_PREPARE_ONLY": "1",
            "PORTWYN_ZINK_MESA_VARIANT": "mesa-26.2-stable", "PORTWYN_ZINK_DESKTOP": desktop})
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        return result.stderr

    def downloads(self):
        calls = self.mac / "calls"
        return len(calls.read_text().splitlines()) if calls.exists() else 0

    def test_it_is_fetched_once_and_kept(self):
        self.prepare()
        self.assertEqual(self.kept.read_bytes(), HEADER)
        (self.mac / "offline").touch()
        self.prepare()
        self.assertEqual(self.downloads(), 1)

    def test_a_damaged_copy_is_replaced(self):
        self.kept.write_bytes(b"half")
        self.prepare()
        self.assertEqual(self.kept.read_bytes(), HEADER)

    def test_offline_without_it_stops_the_check(self):
        (self.mac / "offline").touch()
        self.assertIn("cannot download https://gitlab.freedesktop.org/", self.prepare(1))

    def test_another_file_is_refused_and_not_kept(self):
        (self.mac / "header").write_bytes(b"other")
        self.assertIn("checksum mismatch", self.prepare(1))
        self.assertFalse(self.kept.exists())

    def test_only_the_desktop_build_needs_it(self):
        (self.mac / "offline").touch()
        self.prepare(desktop="0")
        self.assertEqual(self.downloads(), 0)


if __name__ == "__main__":
    unittest.main()
