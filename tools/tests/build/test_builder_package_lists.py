"""The package lists guest builders write inside their containers."""

from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[3]
BUILDERS = sorted((ROOT / "scripts/build").rglob("build-*"))


class BuilderPackageListTests(unittest.TestCase):
    def test_dpkg_fields_reach_dpkg(self):
        # In double quotes the container's shell expands ${Package} to nothing.
        fields = re.compile(r'dpkg-query[^\n]*"[^"\n]*(?<!\\)\$\{')
        for path in BUILDERS:
            with self.subTest(path.name):
                self.assertNotRegex(path.read_text(), fields)

    def test_an_empty_list_stops_the_build(self):
        for name, lists in (("build-fex-guest", 1), ("build-neptune-guest", 2)):
            text = (ROOT / "scripts/build/guest" / name).read_text()
            written = re.findall(r"> (/\S+/builder-packages\.lock)\n\s+(.*)\n", text)
            self.assertEqual(len(written), lists, name)
            for path, check in written:
                self.assertEqual(check, f'grep -q "^libc6" {path}')


if __name__ == "__main__":
    unittest.main()
