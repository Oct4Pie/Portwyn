import hashlib
from pathlib import Path
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib import public_material


def listing(*paths, base):
    return "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(base)}\n" for p in paths)


class ProvenanceTest(unittest.TestCase):
    def test_compiler_identity_omits_install_path(self):
        version = "Apple clang version 24.0.0\nTarget: arm64-apple-darwin26\nThread model: posix"
        record = {"toolchain": {"compiler": version + "\nInstalledDir: /opt/xcode/usr/bin"}}
        self.assertEqual(public_material.provenance(record), {"toolchain": {"compiler": version}})


class GuestLocksTest(unittest.TestCase):
    def test_checksum_lists_follow_rewritten_locks(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            layer = root / "opt/portwyn/frame-limiter"
            zink = root / "opt/portwyn/zink"
            layer.mkdir(parents=True)
            zink.mkdir(parents=True)
            (layer / "build.lock").write_text("sdk=x\n")
            (layer / "layer.so").write_bytes(b"elf")
            (layer / "artifacts.sha256").write_text(listing(layer / "layer.so", layer / "build.lock", base=layer))
            (zink / "build.lock").write_text("revision=1\n")
            (zink / "artifacts.sha256").write_text(listing(zink / "build.lock", base=root))
            public_material.guest_locks(root)
            self.assertIn("source_build_record_sha256=", (layer / "build.lock").read_text())
            self.assertEqual((layer / "artifacts.sha256").read_text(),
                             listing(layer / "layer.so", layer / "build.lock", base=layer))
            self.assertEqual((zink / "artifacts.sha256").read_text(), listing(zink / "build.lock", base=root))

    def test_developer_overlay_normalizes_new_records_without_changing_player_records(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            player = root / "opt/portwyn/player"
            player.mkdir(parents=True)
            raw_path = str(Path("/") / "Users" / "fixture" / "work" / "source")
            (player / "build.lock").write_text(f"source={raw_path}\nrevision=1\n")
            (player / "build.json").write_text('{"revision":"2"}')
            (player / "artifacts.sha256").write_text(
                listing(player / "build.lock", player / "build.json", base=player))
            public_material.guest_locks(root)
            before = {p.name: p.read_bytes() for p in player.iterdir()}
            for name in ("venus-guest", "dxvk-compat"):
                overlay = root / "opt/portwyn" / name
                overlay.mkdir()
                (overlay / "build.lock").write_text(f"source={raw_path}\nrevision=3\n")
                (overlay / "artifacts.sha256").write_text(listing(overlay / "build.lock", base=overlay))
            public_material.guest_locks(root)
            self.assertEqual(before, {p.name: p.read_bytes() for p in player.iterdir()})
            for name in ("venus-guest", "dxvk-compat"):
                overlay = root / "opt/portwyn" / name
                self.assertNotIn(raw_path, (overlay / "build.lock").read_text())
                self.assertIn("revision=3", (overlay / "build.lock").read_text())
                self.assertEqual((overlay / "artifacts.sha256").read_text(),
                                 listing(overlay / "build.lock", base=overlay))
            after = {p.relative_to(root): p.read_bytes() for p in root.rglob("*") if p.is_file()}
            public_material.guest_locks(root)
            self.assertEqual(after, {p.relative_to(root): p.read_bytes() for p in root.rglob("*") if p.is_file()})


if __name__ == "__main__":
    unittest.main()
