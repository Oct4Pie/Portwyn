import hashlib
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

from tools.build import recorded_hashes as recorded
from tools.lib import patch_identity

SCRIPT = """one="$project_dir/tools/one.h"
one_sha256={one}
test "$(shasum -a 256 "$one" | awk '{{print $1}}')" = \\
    {one} || exit 1
two="$project_dir/patches/x/two.patch"
test "$two_sha256" = {two} || exit 1
for name in a b \\
    c; do
    all="$all $project_dir/patches/x/$name.patch"
done
test "$all_sha256" = {both}
archive_sha256={one}
built="$project_dir/build/built"
built_sha256={one}
"""


class RecordedHashes(unittest.TestCase):
    def test_records_in_a_script(self):
        one, two, both = ("1" * 64, "2" * 64, "3" * 64)
        self.assertEqual(recorded.script(SCRIPT.format(one=one, two=two, both=both)), [
            (2, one, ["tools/one.h"]), (3, one, ["tools/one.h"]), (6, two, ["patches/x/two.patch"]),
            (11, both, ["patches/x/a.patch", "patches/x/b.patch", "patches/x/c.patch"])])

    def test_a_patch_counts_by_its_identity(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "a.patch").write_text("From: x\n\n--- a\n+++ b\n")
            first = recorded.digest(["a.patch"], root)
            (root / "a.patch").write_text("Another header\n\n--- a\n+++ b\n")
            self.assertEqual(recorded.digest(["a.patch"], root), first)
            self.assertNotEqual(recorded.digest(["a.patch", "a.patch"], root), first)

    def test_all_are_right_and_an_old_one_is_named(self):
        for name, line, digest, paths in recorded.records():
            with self.subTest(f"{name}:{line}"):
                self.assertEqual(recorded.digest(paths), digest, paths)

    def test_no_record_is_missed(self):
        """Every hash in the build files that is the hash of a file of ours must be among the records."""
        files = subprocess.run(["git", "-C", recorded.ROOT, "ls-files", "-z"], check=True, capture_output=True,
                               text=True).stdout.split("\0")
        ours = {}
        for name in filter(None, files):
            if (recorded.ROOT / name).is_file():
                data = (recorded.ROOT / name).read_bytes()
                ours[hashlib.sha256(data).hexdigest()] = ours[patch_identity.digest(name, data)] = name
        known = {(name, digest) for name, _, digest, _ in recorded.records()}
        for name in files:
            if not name.startswith(("scripts/", "tools/", "config/", "crates/", "guest/")) or name.startswith("tools/tests/"):
                continue
            path = recorded.ROOT / name
            if path.is_file() and b"\0" not in (data := path.read_bytes()):
                for digest in re.findall(recorded.HASH, data.decode(errors="replace")):
                    if digest in ours:
                        self.assertIn((name, digest), known, ours[digest])


if __name__ == "__main__":
    unittest.main()
