"""The archives of Meson's wrap files are kept for a build without a network."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tools.tests.lib.own_repository import own_repository

SCRIPT = Path(__file__).resolve().parents[2] / "build/meson_packages.py"
CURL = """#!/bin/sh
for url; do :; done
echo "$url" >> "$MAC/calls"
cat "$MAC/${url##*/}" 2>/dev/null || exit 22
"""


class MesonPackages(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.mac = Path(folder.name)
        self.kept = self.mac / "kept"
        curl = self.mac / "bin/curl"
        curl.parent.mkdir()
        curl.write_text(CURL)
        curl.chmod(0o755)
        wraps = self.mac / "source/subprojects"
        wraps.mkdir(parents=True)
        digest = hashlib.sha256(b"good").hexdigest()
        (wraps / "zlib.wrap").write_text(
            "[wrap-file]\ndirectory = zlib\n"
            f"source_url = https://a.example/zlib\nsource_fallback_url = https://b.example/zlib-2\n"
            f"source_filename = zlib.tar\nsource_hash = {digest}\n"
            f"patch_url = https://a.example/zlib%20patch\npatch_filename = zlib.zip\npatch_hash = {digest}\n\n"
            "[provide]\nzlib = zlib_dep\n")
        for command in (["init", "-q"], ["add", "."], ["commit", "-qm", "pin"]):
            subprocess.run(["git", "-C", wraps.parent, "-c", "user.name=t", "-c", "user.email=t@t", *command], check=True)
        # The pinned revision counts, not the files in the checkout.
        (wraps / "zlib.wrap").write_text("")
        for name in ("zlib", "zlib%20patch"):
            (self.mac / name).write_bytes(b"good")

    def fetch(self, code=0):
        result = subprocess.run([sys.executable, "-B", SCRIPT, self.mac / "source", "HEAD", self.kept, "zlib"],
                                capture_output=True, text=True,
                                env={"PATH": f"{self.mac}/bin:{os.environ['PATH']}", "MAC": str(self.mac)})
        self.assertEqual(result.returncode, code, result.stderr)
        return result.stderr

    def calls(self):
        return (self.mac / "calls").read_text().split()

    def test_archive_and_patch_are_fetched_once(self):
        self.fetch()
        self.assertEqual({path.name: path.read_bytes() for path in self.kept.iterdir()},
                         {"zlib.tar": b"good", "zlib.zip": b"good"})
        self.fetch()
        self.assertEqual(self.calls(), ["https://a.example/zlib", "https://a.example/zlib%20patch"])

    def test_a_damaged_copy_is_replaced(self):
        self.fetch()
        (self.kept / "zlib.tar").write_bytes(b"half")
        self.fetch()
        self.assertEqual((self.kept / "zlib.tar").read_bytes(), b"good")

    def test_the_second_address_is_used(self):
        (self.mac / "zlib").write_bytes(b"other")
        (self.mac / "zlib-2").write_bytes(b"good")
        self.fetch()
        self.assertEqual((self.kept / "zlib.tar").read_bytes(), b"good")

    def test_all_missing_files_are_named_and_none_is_kept(self):
        (self.mac / "zlib").write_bytes(b"other")
        (self.mac / "zlib-2").write_bytes(b"other")
        (self.mac / "zlib%20patch").unlink()
        self.assertEqual(self.fetch(1).splitlines(), [
            "checksum mismatch for https://b.example/zlib-2", "cannot download https://a.example/zlib%20patch"])
        self.assertFalse(self.kept.exists())


if __name__ == "__main__":
    unittest.main()
