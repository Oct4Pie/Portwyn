import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools.build.frozen_proton_media import verify


class FrozenMediaTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name)
        self.root = self.repo / "media"
        self.proton = self.repo / "proton"
        self.proton.mkdir()
        (self.proton / "build.lock").write_text("sdk_image=sdk\nwine_revision=wine\n")
        for directory in ("scripts/build/guest", "patches/proton", "patches/gstreamer", "patches/ffmpeg"):
            (self.repo / directory).mkdir(parents=True)
        for number in ("0015", "0016", "0017", "0019", "0020", "0021", "0024"):
            (self.repo / "patches/proton" / (number + "-test.patch")).write_text(number)
        (self.repo / "patches/gstreamer/0001-test.patch").write_text("gst")
        (self.repo / "patches/ffmpeg/0001-test.patch").write_text("ffmpeg")
        for name, builder in (("ffmpeg", "build-proton-media"),
                              ("plugins", "build-proton-media-plugins"),
                              ("wine", "build-proton-media-wine")):
            recipe = self.repo / "scripts/build/guest" / builder
            recipe.write_text(builder)
            component = self.root / name
            (component / "source").mkdir(parents=True)
            (component / "source" / builder).write_bytes(recipe.read_bytes())
            patches = self.repo / "patches" / {
                "wine": "proton", "plugins": "gstreamer", "ffmpeg": "ffmpeg"}[name]
            for source in patches.glob("*.patch"):
                (component / "source" / source.name).write_bytes(source.read_bytes())
            (component / "payload").write_text(name)
            checksum = hashlib.sha256((component / "payload").read_bytes()).hexdigest()
            (component / "artifacts.sha256").write_text(checksum + "  payload\n")
            (component / "build.lock").write_text(
                "sdk=sdk\nwine_revision=wine\ngstreamer_revision=gst\nbuilder_sha256="
                + hashlib.sha256(recipe.read_bytes()).hexdigest() + "\n")

    def check(self):
        with patch("tools.build.frozen_proton_media.subprocess.check_output", return_value="gst\n"):
            verify(self.root, self.proton, self.repo)

    def test_finished_payload_without_compiler_tree(self):
        self.check()

    def test_corrupt_payload_rejected(self):
        (self.root / "wine/payload").write_text("changed")
        with self.assertRaises(subprocess.CalledProcessError):
            self.check()

    def test_changed_patch_rejected(self):
        (self.repo / "patches/proton/0021-test.patch").write_text("changed")
        with self.assertRaisesRegex(ValueError, "stale patch"):
            self.check()

    def test_different_paired_wine_rejected(self):
        (self.proton / "build.lock").write_text("sdk_image=sdk\nwine_revision=other\n")
        with self.assertRaisesRegex(ValueError, "source revision"):
            self.check()

    def test_receipt_from_before_the_move_matches(self):
        old = b'#!/bin/sh\nproject_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)\n'
        for name, builder in (("ffmpeg", "build-proton-media"),
                              ("plugins", "build-proton-media-plugins"),
                              ("wine", "build-proton-media-wine")):
            component = self.root / name
            (component / "source" / builder).write_bytes(old)
            lock = (component / "build.lock").read_text().rsplit("builder_sha256=", 1)[0]
            (component / "build.lock").write_text(lock + "builder_sha256=" + hashlib.sha256(old).hexdigest() + "\n")
            (self.repo / "scripts/build/guest" / builder).write_bytes(old.replace(b"/..", b"/../../.."))
        self.check()

    def test_changed_recipe_rejected(self):
        (self.repo / "scripts/build/guest/build-proton-media").write_text("changed")
        with self.assertRaisesRegex(ValueError, "stale builder"):
            self.check()
