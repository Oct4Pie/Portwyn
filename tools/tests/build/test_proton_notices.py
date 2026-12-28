#!/usr/bin/env python3
"""Notices of what Proton's build downloads, on made-up archives and crates."""
from __future__ import annotations

import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.build import proton_notices


class ProtonNoticesTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.build, self.contrib, self.output = (self.root / name for name in ("build", "contrib", "notices"))
        archives = {self.build / "obj-piper-aarch64/f/src/1.0.zip": {"fmt-1.0/LICENSE.rst": b"fmt\n", "fmt-1.0/src/a.cc": b"x"},
                    self.build / "obj-piper-phonemize-aarch64/download/onnx-1.tgz": {
                        "onnx-1/LICENSE": b"onnx\n", "onnx-1/ThirdPartyNotices.txt": b"others\n"},
                    self.contrib / "xalia.zip": {"xalia.exe": b"MZ"}}
        for path, files in archives.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            if path.suffix == ".zip":
                with zipfile.ZipFile(path, "w") as archive:
                    for name, data in files.items():
                        archive.writestr(name, data)
            else:
                with tarfile.open(path, "w:gz") as archive:
                    for name, data in files.items():
                        info = tarfile.TarInfo(name)
                        info.size = len(data)
                        archive.addfile(info, io.BytesIO(data))
        self.write("docs/xalia/LICENSE", "xalia\n")
        self.write("docs/xalia/README.md", "where from\n")
        self.pins = [dict(id="proton-" + path.stem, version="1", license="MIT", repository="https://example.invalid",
                          url="https://example.invalid/" + path.name, sha256=hashlib.sha256(path.read_bytes()).hexdigest())
                     for path in archives]
        self.pins[2]["texts"] = "docs/xalia"
        self.save_pins()
        crate = "build/cargo-home/registry/src/index/used-1.0.0/"
        self.write(crate + "Cargo.toml", '[package]\nname = "used"\nversion = "1.0.0"\nlicense = "MIT"\n')
        self.write(crate + "LICENSE-MIT", "used\n")
        self.write("build/cargo-home/registry/src/index/unused-1.0.0/LICENSE", "unused\n")
        self.write("build/src-gst_plugins_rs/Cargo.lock", "".join(
            f'[[package]]\nname = "{name}"\nversion = "1.0.0"\nsource = "registry"\nchecksum = "{name}"\n'
            for name in ("used", "unused")))
        self.write(f"build/{proton_notices.CRATES}/used.d",
                   "/build/libused.rlib: /build/cargo-home/registry/src/index/used-1.0.0/src/lib.rs\n")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def save_pins(self):
        self.write("config/third-party-notices.json", json.dumps(dict(proton_downloads=self.pins)))

    def collect(self):
        return proton_notices.collect(self.build, self.contrib, self.output, self.root)

    def test_texts_come_from_the_archives_and_compiled_crates(self):
        self.assertFalse(proton_notices.current(self.output, self.root))
        self.assertEqual(self.collect(), 4)
        self.assertTrue(proton_notices.current(self.output, self.root))
        rows = json.loads((self.output / "index.json").read_text())["components"]
        self.assertEqual({row["id"]: sorted(row["files"]) for row in rows}, {
            "proton-1.0": ["LICENSE.rst"], "proton-onnx-1": ["LICENSE", "ThirdPartyNotices.txt"],
            "proton-xalia": ["LICENSE"], "proton-crate-used-1.0.0": ["LICENSE-MIT"]})
        self.assertEqual((self.output / "proton-onnx-1/ThirdPartyNotices.txt").read_bytes(), b"others\n")

    def test_mounted_cargo_source_wins_over_stale_inline_sources(self):
        mounted = self.root / "build-cache/cargo-home"
        mounted.parent.mkdir()
        (self.build / "cargo-home").rename(mounted)
        self.write("build/cargo-home/registry/src/index/used-1.0.0/LICENSE-MIT", "stale inline text")
        self.assertEqual(self.collect(), 4)
        self.assertEqual((self.output / "proton-crate-used-1.0.0/LICENSE-MIT").read_bytes(), b"used\n")
        self.assertTrue(proton_notices.current(self.output, self.root))

    def test_incomplete_mounted_cargo_does_not_use_stale_inline_sources(self):
        (self.root / "build-cache/cargo-home").mkdir(parents=True)
        with self.assertRaises(FileNotFoundError):
            self.collect()

    def test_changed_text_or_pin_is_collected_again(self):
        self.collect()
        (self.output / "proton-xalia/LICENSE").write_text("changed\n")
        self.assertFalse(proton_notices.current(self.output, self.root))
        self.collect()
        self.assertTrue(proton_notices.current(self.output, self.root))
        self.pins[0]["sha256"] = "0" * 64
        self.save_pins()
        self.assertFalse(proton_notices.current(self.output, self.root))
        with self.assertRaisesRegex(ValueError, "not the pinned archive"):
            self.collect()

    def test_missing_archive_text_or_crates_stop_the_build(self):
        (self.root / "docs/xalia/LICENSE").unlink()
        with self.assertRaisesRegex(ValueError, "proton-xalia: no licence text"):
            self.collect()
        (self.contrib / "xalia.zip").unlink()
        with self.assertRaisesRegex(ValueError, "the build has no xalia.zip"):
            self.collect()
        (self.build / proton_notices.CRATES / "used.d").unlink()
        with self.assertRaisesRegex(ValueError, "no dependency files"):
            proton_notices.crates(self.build)


if __name__ == "__main__":
    unittest.main()
