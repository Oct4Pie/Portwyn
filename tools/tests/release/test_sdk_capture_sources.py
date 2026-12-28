import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

from tools.release import sdk_capture_sources as sdk


class SDKCaptureSourcesTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.files = {"v.orig.tar.xz": b"source", "v.dsc": b"descriptor", "v.debian.tar.xz": b"recipe"}
        for name, data in self.files.items():
            (self.root / name).write_bytes(data)
        blob = io.BytesIO()
        with tarfile.open(fileobj=blob, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for n,b in sorted(self.files.items()):
                item = tarfile.TarInfo(n)
                item.size = len(b)
                tar.addfile(item, io.BytesIO(b))
        data = blob.getvalue()
        self.pin = {"id": "capture", "archive": "capture.tar", "files": {
            n: hashlib.sha256(b).hexdigest() for n, b in self.files.items()},
            "archive_size":len(data), "archive_sha256":hashlib.sha256(data).hexdigest()}
        p = self.root / sdk.PIN
        p.parent.mkdir()
        p.write_text(json.dumps(self.pin))
        self.dest = self.root / "capture.tar"

    def test_offline_reproducible_and_no_clobber(self):
        sdk.pack(self.root, self.root, self.dest)
        self.assertEqual(hashlib.sha256(self.dest.read_bytes()).hexdigest(), self.pin["archive_sha256"])
        with tarfile.open(self.dest) as t:
            self.assertEqual({n:t.extractfile(n).read() for n in t.getnames()}, self.files)
        with self.assertRaisesRegex(ValueError, "new path"):
            sdk.pack(self.root, self.root, self.dest)

    def test_wrong_source_fails_without_artifact(self):
        (self.root / "v.dsc").write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError, "incorrect source"):
            sdk.pack(self.root, self.root, self.dest)
        self.assertFalse(self.dest.exists())

    def test_absent_or_mutated_source_receipt_fails(self):
        record = {"sha256": self.pin["archive_sha256"], "size": self.pin["archive_size"]}
        self.assertEqual(sdk.release_input_differences({"files":{"sources/capture.tar":record}}, self.root), [])
        for bad in ({}, {"size":1, "sha256":record["sha256"]}, {"size":record["size"], "sha256":"0"*64}):
            self.assertTrue(sdk.release_input_differences({"files":{"sources/capture.tar":bad}}, self.root))
