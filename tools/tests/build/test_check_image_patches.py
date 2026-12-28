import hashlib
import io
import json
import os
from pathlib import Path
import re
import tarfile
import tempfile
import unittest
from unittest import mock

from tools.build import check_image_patches as image

PATCH = "--- a/src/bar.c\n+++ b/src/bar.c\n@@ -1 +1 @@\n-{old}\n+{new}\n"


class CheckImagePatchesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.sources = self.root / "sources"
        self.sources.mkdir()
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w:gz") as tar:
            info = tarfile.TarInfo("sfwbar-1/src/bar.c")
            info.size = 4
            tar.addfile(info, io.BytesIO(b"one\n"))
        self.archive = data.getvalue()
        self.digest = hashlib.sha256(self.archive).hexdigest()
        (self.root / "tools/desktop").mkdir(parents=True)
        dockerfile = self.root / image.RUNTIME
        dockerfile.parent.mkdir(parents=True)
        dockerfile.write_text(
            "RUN curl -fL https://example.org/sfwbar/archive/1.tar.gz \\\n"
            f"    && printf '%s  %s\\n' {self.digest} /build/1.tar.gz \\\n"
            "    && patch --fuzz=0 -p1 < /build/sfwbar-b.patch \\\n"
            "    && patch --fuzz=0 -p1 < /build/sfwbar-a.patch\n")
        self.patch("b", "one", "two")
        self.patch("a", "two", "three")

    def patch(self, name, old, new):
        (self.root / f"tools/desktop/sfwbar-{name}.patch").write_text(PATCH.format(old=old, new=new))

    def check(self):
        return image.check("sfwbar", self.sources, root=self.root)

    def test_patches_apply_in_the_dockerfile_order(self):
        (self.sources / self.digest).write_bytes(self.archive)
        self.assertEqual(self.check(), 2)

    def test_a_moved_hunk_without_context_applies(self):
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w:gz") as tar:
            info = tarfile.TarInfo("sfwbar-1/src/bar.c")
            info.size = 10
            tar.addfile(info, io.BytesIO(b"x\none\nend\n"))
        archive = data.getvalue()
        digest = hashlib.sha256(archive).hexdigest()
        dockerfile = self.root / image.RUNTIME
        dockerfile.write_text(dockerfile.read_text().replace(self.digest, digest))
        (self.sources / digest).write_bytes(archive)
        self.assertEqual(self.check(), 2)

    def test_a_patch_that_does_not_apply_is_named(self):
        (self.sources / self.digest).write_bytes(self.archive)
        self.patch("a", "other", "three")
        with self.assertRaisesRegex(ValueError, "sfwbar-a.patch does not apply"):
            self.check()

    def test_a_missing_archive_is_not_downloaded(self):
        with self.assertRaises(image.Missing):
            self.check()

    def test_a_damaged_archive_is_refused(self):
        (self.sources / self.digest).write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "damaged"):
            self.check()

    def kernel(self, content=b"one\n"):
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w:xz") as tar:
            for name, text in (("linux-6/src/bar.c", content), ("linux-6/src/other.c", b"other\n")):
                info = tarfile.TarInfo(name)
                info.size = len(text)
                tar.addfile(info, io.BytesIO(text))
        digest = hashlib.sha256(data.getvalue()).hexdigest()
        folder = self.root / image.KERNEL_PATCHES
        for path, text in ((self.root / image.KERNEL, f"version=6\nexpected={digest}\n"),
                           (folder / "build.sh", "patches='b\n    a'\n"),
                           (folder / "b.patch", PATCH.format(old="one", new="two")),
                           (folder / "a.patch", PATCH.format(old="two", new="three"))):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        archive = self.root / "build/upstream/linux-6.tar.xz"
        archive.parent.mkdir(parents=True, exist_ok=True)
        archive.write_bytes(data.getvalue())
        return archive

    def test_kernel_patches_apply_in_the_builder_order(self):
        self.kernel()
        self.assertEqual(image.kernel(self.root), 2)

    def test_a_kernel_patch_that_does_not_apply_is_named(self):
        self.kernel(b"two\n")
        with self.assertRaisesRegex(ValueError, "b.patch does not apply"):
            image.kernel(self.root)

    def test_a_missing_or_damaged_kernel_archive(self):
        archive = self.kernel()
        archive.write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "damaged"):
            image.kernel(self.root)
        archive.unlink()
        # The build checks look for these words.
        with self.assertRaisesRegex(image.Missing, "^not checked, "):
            image.kernel(self.root)

    def test_the_kernel_series_is_every_patch_beside_the_builder(self):
        inside = (image.ROOT / image.KERNEL_PATCHES / "build.sh").read_text()
        names = re.search(r"(?m)^patches='([^']+)'$", inside)[1].split()
        self.assertEqual(sorted(names), sorted(path.stem for path in (image.ROOT / image.KERNEL_PATCHES).glob("*.patch")))

    def image_steps(self):
        copied = self.root / "tools/desktop/labwc.patch"
        copied.write_text("patch")
        for path, text in (
            (image.RUNTIME, "FROM debian AS desktop-base\nRUN apt-get update\n"
                            "FROM desktop-base AS labwc-build\nCOPY desktop/labwc.patch /build/\n"
                            "RUN curl -fL https://example.org/labwc.tar.gz \\\n    # why\n    && make\n"
                            "FROM desktop-base AS media\nRUN python3 /tmp/install-media-debs.py\n"),
            (image.DESKTOP, "ARG PORTWYN_LABWC_BUILD_BASE\nFROM ${PORTWYN_LABWC_BUILD_BASE}\n"
                            "RUN curl -fL https://example.org/pixman.tar.gz\n"),
            (image.EARLYOOM, "FROM debian AS build\nADD https://example.org/earlyoom.tar.gz /build/\n"),
            (image.MEDIA, json.dumps({"snapshot": "2026", "packages": [{"Filename": "pool/a.deb"}]})),
        ):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        os.utime(copied, (100, 100))
        return {"apt": "exec apt-get update", "labwc": "exec curl -fL https://example.org/labwc.tar.gz && make",
                "pixman": "exec curl -fL https://example.org/pixman.tar.gz",
                "media": "exec python3 /tmp/install-media-debs.py",
                "earlyoom": "[2/3] ADD https://example.org/earlyoom.tar.gz /build/"}

    def wanted(self, steps, **times):
        kept = [(text, times.get(name, 200)) for name, text in steps.items() if times.get(name, 200)]
        urls, have = image.downloads(kept, self.root)
        self.assertEqual(len(urls) + have, 4)
        return [url.rsplit("/", 1)[1].split(".")[0] for url in urls]

    def test_only_downloads_that_docker_lacks_are_tried(self):
        steps = self.image_steps()
        self.assertEqual(self.wanted(steps), [])
        self.assertEqual(self.wanted(steps, pixman=0), ["pixman"])
        self.assertEqual(self.wanted(steps, media=0, earlyoom=0), ["a", "earlyoom"])
        # A step before it runs again, or a copied file is newer.
        self.assertEqual(self.wanted(steps, apt=0), ["labwc", "a", "pixman"])
        self.assertEqual(self.wanted(steps, labwc=50), ["labwc", "pixman"])
        self.assertEqual(self.wanted({}), ["labwc", "a", "pixman", "earlyoom"])

    def test_dockers_list_of_steps(self):
        text = ("ID:\t\ta\nCreated at:\t1970-01-01 00:01:40.5 +0000 UTC\nDescription:\tmount / from exec /bin/sh -c a   && b: c\n\n"
                "ID:\t\tb\nDescription:\tno time\n\nReclaimable:\t1GB\nTotal:\t\t1GB\n")
        with mock.patch.object(image.subprocess, "run", return_value=mock.Mock(stdout=text)):
            self.assertEqual(image.docker_steps(), [("mount / from exec /bin/sh -c a && b: c", 100.0)])

    def test_addresses_that_do_not_answer_are_all_named(self):
        def run(command, **_):
            return mock.Mock(returncode=22 if command[-1] != "https://b" else 0)
        with mock.patch.object(image, "docker_steps", return_value=[]), mock.patch.object(image.subprocess, "run", run), \
                mock.patch.object(image, "downloads", return_value=(["https://a", "https://b", "https://c"], 2)):
            with self.assertRaisesRegex(ValueError, "^cannot download https://a, https://c$"):
                image.addresses()

    def test_the_downloads_in_the_dockerfiles_are_found(self):
        urls, have = image.downloads([])
        self.assertEqual(have, 0)
        for dockerfile in (image.RUNTIME, image.DESKTOP, image.EARLYOOM):
            for url in re.findall(r"(?:curl|ADD) [^#]*?(https://\S+)", (image.ROOT / dockerfile).read_text()):
                self.assertIn(url, urls)

    def test_every_patch_in_the_dockerfiles_belongs_to_a_series(self):
        for dockerfile in (image.RUNTIME, image.DESKTOP):
            text = (image.ROOT / dockerfile).read_text()
            names = image.applied(text)
            self.assertEqual(len(names), len(re.findall(r"\bpatch\b[^\n]*<", text)))
            series = [row for row in image.SERIES.values() if row[0] == dockerfile]
            for name in names:
                folders = [folder for _, prefix, folder, _ in series if name.startswith(prefix)]
                self.assertEqual(len(folders), 1, name)
                self.assertTrue((image.ROOT / folders[0] / name).is_file(), name)
            for _, _, _, part in series:
                if part:
                    image.archive(text, part)


if __name__ == "__main__":
    unittest.main()
