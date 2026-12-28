import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path

from tools.lib import cache_versions

ROOT = Path(__file__).resolve().parents[3]


class CacheVersionTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        entry = tomllib.loads((ROOT / cache_versions.CONFIG).read_text())["fex"]
        names = {cache_versions.CONFIG, *(copy["file"] for copy in entry["copies"])}
        names |= {path.relative_to(ROOT).as_posix() for pattern in entry["inputs"] for path in ROOT.glob(pattern)}
        for name in names:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, self.root / name)
        self.patch = sorted((self.root / "patches/fex-exp11").glob("*.patch"))[-1]
        self.copy = self.root / "scripts/build-runtime-guest"
        self.number = entry["number"]

    def test_this_tree_matches(self):
        self.assertEqual(cache_versions.check(ROOT), [])

    def test_a_changed_patch_needs_a_decision(self):
        self.patch.write_text(self.patch.read_text() + "\n")
        self.assertRegex("\n".join(cache_versions.check(self.root)), "its patches changed")
        cache_versions.accept("fex", None, self.root)
        self.assertEqual(cache_versions.check(self.root), [])

    def test_a_new_patch_needs_a_decision(self):
        self.patch.with_name("9999-new.patch").write_text("--- a/x\n+++ b/x\n")
        self.assertEqual(len(cache_versions.check(self.root)), 1)

    def test_a_header_change_does_not(self):
        self.patch.write_text("More words.\n" + self.patch.read_text())
        self.assertEqual(cache_versions.check(self.root), [])

    def test_one_copy_left_behind_fails(self):
        text = self.copy.read_text()
        self.copy.write_text(text.replace(f"fex-disk-cache {self.number}", f"fex-disk-cache {self.number + 1}"))
        self.assertEqual(cache_versions.check(self.root),
                         [f"fex: scripts/build-runtime-guest has {self.number + 1}, {cache_versions.CONFIG} has {self.number}"])


if __name__ == "__main__":
    unittest.main()
