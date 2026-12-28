"""portwyn-grow-root grows the guest's ext4 root only when its disk grew."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import contextlib
import io
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "guest/runtime/portwyn-grow-root"
MKE2FS = shutil.which("mke2fs") or "/opt/homebrew/opt/e2fsprogs/sbin/mke2fs"


def run(*args):
    result = subprocess.run([sys.executable, "-I", str(SCRIPT), *args],
                            capture_output=True, text=True)
    return result.returncode, result.stdout.strip()


@unittest.skipUnless(Path(MKE2FS).exists(), "needs e2fsprogs' mke2fs")
class GrowRootTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.image = Path(self.directory.name) / "root.ext4"
        with self.image.open("wb") as handle:
            handle.truncate(64 * 1024 * 1024)
        # The runtime image's options: 4 KiB blocks, 64bit, resize_inode.
        subprocess.run([MKE2FS, "-q", "-F", "-t", "ext4", "-b", "4096", "-m", "0",
                        "-O", "64bit", str(self.image)], check=True)
        self.size = Path(self.directory.name) / "size"

    def tearDown(self):
        self.directory.cleanup()

    def sectors(self, mib):
        self.size.write_text(f"{mib * 2048}\n")

    def test_reports_the_grow_it_would_make(self):
        self.sectors(256)
        self.assertEqual(run("--dry-run", str(self.image), str(self.size), "/"),
                         (0, f"PORTWYN_ROOT_SIZE:grown:{64 << 20}->{256 << 20}"))

    def test_asks_the_kernel_for_the_disks_block_count(self):
        self.sectors(256)
        module = runpy.run_path(str(SCRIPT))
        with patch.object(module['fcntl'], 'ioctl') as ioctl, contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(module['main']([str(self.image), str(self.size), '/']), 0)
        _, request, argument = ioctl.call_args.args
        # linux/fs/ext4/ext4.h: EXT4_IOC_RESIZE_FS _IOW('f', 16, __u64). A write
        # request is 1 << 30 | size << 16 | type << 8 | number on ARM64.
        self.assertEqual(request, 1 << 30 | 8 << 16 | ord('f') << 8 | 16)
        self.assertEqual(struct.unpack('=Q', argument), ((256 << 20) // 4096,))

    def test_block_counts_above_32_bits(self):
        superblock = bytearray(1024)
        for offset, layout, value in ((0x38, '<H', 0xEF53), (0x18, '<I', 2), (0x04, '<I', 7),
                                      (0x150, '<I', 3), (0x60, '<I', 0x80)):
            struct.pack_into(layout, superblock, offset, value)
        image = Path(self.directory.name) / 'large'
        blocks = runpy.run_path(str(SCRIPT))['filesystem_blocks']
        image.write_bytes(bytes(1024) + superblock)
        self.assertEqual(blocks(image), (4096, (3 << 32) + 7))
        struct.pack_into('<I', superblock, 0x60, 0)
        image.write_bytes(bytes(1024) + superblock)
        self.assertEqual(blocks(image), (4096, 7))

    def test_never_shrinks_or_regrows(self):
        for mib in (64, 32):
            with self.subTest(mib=mib):
                self.sectors(mib)
                self.assertEqual(run(str(self.image), str(self.size), "/"),
                                 (0, f"PORTWYN_ROOT_SIZE:unchanged:{64 << 20}"))

    def test_a_disk_without_ext4_fails_without_growing(self):
        self.sectors(256)
        other = Path(self.directory.name) / "blank"
        other.write_bytes(bytes(4096))
        status, out = run(str(other), str(self.size), "/")
        self.assertEqual(status, 1)
        self.assertTrue(out.startswith("PORTWYN_ROOT_SIZE:grow-failed:"), out)


if __name__ == "__main__":
    unittest.main()
