from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.build import verify_desktop_seed


class DesktopSeedTests(unittest.TestCase):
    def test_requires_both_bundled_chromium_pins(self):
        lock_path = "/opt/portwyn/chromium/portwyn-bundle.lock"
        chromium = b"chromium 156.0.8078.159-1~deb13u1\n"
        common = b"chromium-common 156.0.8078.159-1~deb13u1\n"
        existing_file = Path(__file__)

        for lock, mismatches in (
            (chromium + common, []),
            (chromium, [lock_path]),
            (chromium + b"chromium-common 153.0.8010.47-2~deb13u1\n", [lock_path]),
            (b"", [lock_path]),
        ):
            with (
                self.subTest(lock=lock),
                patch.object(verify_desktop_seed, "ASSETS", {}),
                patch.object(verify_desktop_seed, "REQUIRED_PATHS", ()),
                patch.object(verify_desktop_seed, "ABSENT_PATHS", ()),
                patch.object(verify_desktop_seed.subprocess, "run") as run,
            ):
                replies = {
                    f"cat {lock_path}": lock,
                    "cat /usr/share/portwyn-openssh-package.lock": b"openssh-server=1:10.0p1-7+deb13u4\n",
                    "cat /var/lib/dpkg/status": (
                        b"Package: openssh-server\nStatus: install ok installed\nVersion: 1:10.0p1-7+deb13u4\n"
                    ),
                }
                run.side_effect = lambda args, **kwargs: subprocess.CompletedProcess(
                    args, 0, stdout=replies[args[2]],
                )
                self.assertEqual(verify_desktop_seed.verify(existing_file, existing_file, existing_file), mismatches)

    def test_heroic_downloads_on_first_use_and_is_not_in_the_image(self):
        existing_file = Path(__file__)
        source = Path(verify_desktop_seed.__file__).resolve().parents[2] / "guest/runtime"
        self.assertIn("/opt/Heroic", verify_desktop_seed.ABSENT_PATHS)
        self.assertNotIn("/opt/Heroic/heroic", verify_desktop_seed.REQUIRED_PATHS)
        self.assertEqual(verify_desktop_seed.ASSETS["../../config/heroic.json"], "/usr/local/share/portwyn/heroic.json")
        for name in verify_desktop_seed.ASSETS:
            self.assertTrue((source / name).is_file(), name)
        for present, mismatches in ((False, []), (True, ["present: /opt/Heroic"])):
            with (
                self.subTest(present=present),
                patch.object(verify_desktop_seed, "ASSETS", {}),
                patch.object(verify_desktop_seed, "REQUIRED_PATHS", ()),
                patch.object(verify_desktop_seed.subprocess, "run") as run,
            ):
                replies = {
                    "cat /opt/portwyn/chromium/portwyn-bundle.lock": (
                        b"chromium 156.0.8078.159-1~deb13u1\nchromium-common 156.0.8078.159-1~deb13u1\n"),
                    "cat /usr/share/portwyn-openssh-package.lock": b"openssh-server=1:10.0p1-7+deb13u4\n",
                    "cat /var/lib/dpkg/status": (
                        b"Package: openssh-server\nStatus: install ok installed\nVersion: 1:10.0p1-7+deb13u4\n"),
                    # debugfs exits zero and prints an error for a missing path.
                    "stat /opt/Heroic": b"Inode: 12   Type: directory\n" if present else b"File not found by ext2_lookup\n",
                }
                run.side_effect = lambda args, **kwargs: subprocess.CompletedProcess(args, 0, stdout=replies[args[2]])
                self.assertEqual(verify_desktop_seed.verify(existing_file, existing_file, existing_file), mismatches)
