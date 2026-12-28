from pathlib import Path
import tempfile
import unittest

from tools.build import check_patch_series as series


def patch(old: str, new: str) -> str:
    return f"--- a/x/f.c\n+++ b/x/f.c\n@@ -1,3 +1,3 @@\n one\n-{old}\n+{new}\n three\n"


class PatchSeries(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.file = self.root / "source/x/f.c"
        self.file.parent.mkdir(parents=True)
        self.file.write_text("one\ntwo\nthree\n")
        self.patches = []
        for index, change in enumerate((("two", "2"), ("2", "II"))):
            path = self.root / f"000{index}.patch"
            path.write_text(patch(*change))
            self.patches.append(path)

    def test_order_matters_and_the_source_stays_as_it_was(self):
        for with_patch in (False, True):
            series.check(self.root / "source", self.patches, with_patch=with_patch)
            with self.assertRaisesRegex(ValueError, "0001.patch does not apply"):
                series.check(self.root / "source", self.patches[::-1], with_patch=with_patch)
        self.assertEqual(self.file.read_text(), "one\ntwo\nthree\n")

    def test_present_patch_is_skipped_only_on_request(self):
        self.file.write_text("one\n2\nthree\n")
        with self.assertRaisesRegex(ValueError, "0000.patch"):
            series.check(self.root / "source", self.patches)
        series.check(self.root / "source", self.patches, skip_present=True)


if __name__ == "__main__":
    unittest.main()
