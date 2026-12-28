import copy
import io
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

from tools.release import source_pins

ROOT = Path(__file__).resolve().parents[3]


def pack(folder: Path, change=None, drop=None, extra=None, duplicate=None) -> Path:
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for name in source_pins.tree_patches(ROOT):
            if name == drop:
                continue
            content = (ROOT / name).read_bytes() + (b"\n" if name == change else b"")
            info = tarfile.TarInfo(f"portwyn-recipes-1234567890a/{name}")
            info.size = len(content)
            archive.addfile(info, io.BytesIO(content))
            if name == duplicate:
                archive.addfile(info, io.BytesIO(content))
        if extra:
            archive.addfile(tarfile.TarInfo(f"portwyn-recipes-1234567890a/{extra}"), io.BytesIO())
    packed = subprocess.run(["zstd", "-qc"], input=data.getvalue(), stdout=subprocess.PIPE, check=True).stdout
    path = folder / "portwyn-recipes-1234567890a.tar.zst"
    path.write_bytes(packed)
    return path


@unittest.skipUnless(shutil.which("zstd"), "zstd is not installed")
class PatchTests(unittest.TestCase):
    def problems(self, **options):
        with tempfile.TemporaryDirectory() as name:
            pack(Path(name), **options)
            return source_pins.patch_differences(Path(name), ROOT)

    def test_the_patches_of_this_tree_pass(self):
        self.assertEqual(self.problems(), [])

    def test_a_changed_or_missing_patch_fails(self):
        for folder in ("patches/proton-exp11/", "patches/fex", "patches/gstreamer/", "tools/desktop/"):
            name = next(p for p in sorted(source_pins.tree_patches(ROOT)) if p.startswith(folder))
            with self.subTest(name):
                self.assertEqual(self.problems(change=name),
                                 [f"{name}: changed since portwyn-recipes-1234567890a.tar.zst"])
                self.assertEqual(self.problems(drop=name),
                                 [f"{name}: missing from portwyn-recipes-1234567890a.tar.zst"])

    def test_retired_archive_patch_is_not_in_the_current_tree(self):
        name = "patches/retired.patch"
        self.assertEqual(self.problems(extra=name), [f"{name}: unexpected in portwyn-recipes-1234567890a.tar.zst"])

    def test_duplicate_archive_patch_is_not_accepted_even_when_bytes_match(self):
        name = next(iter(source_pins.tree_patches(ROOT)))
        with self.assertRaisesRegex(ValueError, "duplicate patch paths"):
            self.problems(duplicate=name)

    def test_public_tool_patches_are_verified_too(self):
        name = "tools/tests/gfxsuite/upstream-patches/vkoverhead-darwin-build.patch"
        self.assertIn(name, source_pins.tree_patches(ROOT))
        self.assertEqual(self.problems(change=name), [f"{name}: changed since portwyn-recipes-1234567890a.tar.zst"])

    def test_no_recipes_archive_fails(self):
        with tempfile.TemporaryDirectory() as name:
            self.assertEqual(len(source_pins.patch_differences(Path(name), ROOT)), 1)
            with self.assertRaisesRegex(ValueError, "patches: expected one"):
                source_pins.require_current({}, ROOT, Path(name))


class SourcePinsTests(unittest.TestCase):
    def setUp(self):
        parts = {}
        for part, value, _ in source_pins.pins(ROOT):
            parts.setdefault(part, []).append(value)
        self.delivery = {"components": [{"id": part, "revision": " and ".join(values), "archive": None}
                                        for part, values in parts.items()]}

    def test_the_versions_of_this_tree_pass(self):
        self.assertEqual(source_pins.differences(self.delivery, ROOT), [])

    def test_every_older_or_missing_part_fails(self):
        for index, row in enumerate(self.delivery["components"]):
            for change in ("older", "missing"):
                delivery = copy.deepcopy(self.delivery)
                if change == "older":
                    delivery["components"][index]["revision"] = "1.0"
                else:
                    del delivery["components"][index]
                with self.subTest(part=row["id"], change=change):
                    self.assertIn(row["id"], "\n".join(source_pins.differences(delivery, ROOT)))

    def test_an_earlier_release_archive_fails(self):
        # Versions of a published archive whose own checksums were all right.
        delivery = {"components": [
            {"id": "linux", "revision": "6.18.52", "archive": "portwyn-linux-6.18.52-source.tar"},
            {"id": "wlroots", "revision": "0.19.0", "archive": "wlroots-0.19.0.tar.gz"},
            {"id": "desktop-wlroots", "revision": "0.20.1", "archive": "wlroots-0.20.1.tar.gz"},
            {"id": "host-permissive", "revision": "per host builders", "archive": "libslirp-v4.9.8.tar.gz"}]}
        problems = "\n".join(source_pins.differences(delivery, ROOT))
        for text in ("linux: archive has 6.18.52", "desktop-wlroots: archive has 0.20.1", "host-permissive"):
            self.assertIn(text, problems)
        self.assertNotIn("uses 0.19.0", problems)

    def test_capture_sources_cannot_be_covered_by_the_stock_desktop_archives(self):
        for component in ("labwc", "wlroots"):
            revisions = {key: value for key, value, _ in source_pins.pins(ROOT)
                         if key in (component, "desktop-" + component)}
            self.assertEqual(set(revisions), {component, "desktop-" + component})
            delivery = {"components": [{"id": component, "revision": " and ".join(revisions.values())}]}
            missing = source_pins.differences(delivery, ROOT)
            self.assertTrue(any(p.startswith("desktop-" + component + ": missing") for p in missing))
            self.assertFalse(any(p.startswith(component + ":") for p in missing))

    def test_every_download_of_the_desktop_image_has_a_pin(self):
        patterns = [pattern for _, name, pattern in source_pins.PINS if name == source_pins.DOCKER]
        downloads = [line for line in (ROOT / source_pins.DOCKER).read_text().splitlines()
                     if "curl " in line and "https://" in line
                     and ".debian.tar" not in line]  # packaging of the .orig.tar beside it
        self.assertGreaterEqual(len(downloads), 4)
        for line in downloads:
            with self.subTest(line.strip()):
                self.assertTrue(any(re.search(pattern, line) for pattern in patterns))

    def test_a_longer_version_is_not_a_match(self):
        self.delivery["components"] = [{"id": part, "revision": value + ".1", "archive": None}
                                       for part, value, _ in source_pins.pins(ROOT) if part == "linux"]
        self.assertTrue(any(p.startswith("linux: archive") for p in source_pins.differences(self.delivery, ROOT)))


if __name__ == "__main__":
    unittest.main()
