"""Shader runtime identity follows shader-shaping components only."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import copy
import hashlib
from pathlib import Path
import tempfile
import unittest

from tools.graphics import shader_runtime as sr


def patch(root, name, *paths):
    text = "".join(f"--- a/{p}\n+++ b/{p}\n@@ -1 +1 @@\n-a\n+b\n" for p in paths)
    path = Path(root) / name
    path.write_text(text)
    return path, dict(id=name, sha256=hashlib.sha256(text.encode()).hexdigest())


class Identity(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        files = [patch(self.temp.name, *args) for args in (
            ("0001-dxvk.patch", "src/dxvk/dxvk_device.cpp"),
            ("0002-vkd3d.patch", "libs/vkd3d/device.c", "subprojects/dxil-spirv/dxil_converter.cpp"),
            ("0003-wine-socket.patch", "dlls/ws2_32/socket.c", "server/sock.c"),
            ("0004-winevulkan.patch", "dlls/winevulkan/vulkan.c"),
            ("0005-launcher.patch", "proton"),
        )]
        self.files = {(p["id"], p["sha256"]): path for path, p in files}
        self.patches = [p for _, p in files]
        self.record = {"components": {
            "proton": {"source_revision": "a" * 40, "patches": list(self.patches),
                       "submodules_lock_text": " " + "b" * 40 + " dxvk (v3)\n " + "c" * 40 + " vkd3d-proton (v3)\n "
                       + "d" * 40 + " wine (x)\n " + "e" * 40 + " dxvk/subprojects/dxbc-spirv (x)\n "
                       + "f" * 40 + " FEX (x)\n"},
            "venus": {"source_revision": "1" * 40, "patches": [dict(id="0013-venus.patch", sha256="2" * 64)]},
            "zink": {"source_revision": "1" * 40, "patches": []},
        }}

    def tearDown(self):
        self.temp.cleanup()

    def routes(self, record):
        return sr.identity(record, files=self.files)["routes"]

    def changed(self, mutate):
        record = copy.deepcopy(self.record)
        mutate(record)
        before, after = self.routes(self.record), self.routes(record)
        return {r for r in sr.ROUTES if before[r] != after[r]}

    def test_routes_are_distinct_and_valid(self):
        result = sr.identity(self.record, files=self.files)
        self.assertTrue(sr.valid(result))
        self.assertEqual(len(set(result["routes"].values())), 3)

    def test_unrelated_components_and_patches_keep_the_identity(self):
        c = self.record["components"]
        self.assertEqual(self.changed(lambda r: r["components"]["zink"].update(source_revision="9" * 40)), set())
        self.assertEqual(self.changed(lambda r: r["components"].update(neptune={"source_revision": "9" * 40})), set())
        # A Wine patch outside winevulkan and a FEX gitlink bump.
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(c["proton"]["patches"][2])), set())
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(
            submodules_lock_text=c["proton"]["submodules_lock_text"].replace("f" * 40, "0" * 40))), set())

    def test_translator_changes_reach_only_their_route(self):
        p = self.record["components"]["proton"]
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(p["patches"][0])),
                         {"dxvk-kosmickrisp"})
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].remove(p["patches"][1])),
                         {"vkd3d-proton-kosmickrisp"})
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(
            submodules_lock_text=p["submodules_lock_text"].replace("e" * 40, "0" * 40))), {"dxvk-kosmickrisp"})

    def test_paths_reach_only_the_routes_that_compile_them(self):
        self.assertEqual(sr.routes_for("libs/musl/src/math/pow.c"), set())
        self.assertEqual(sr.routes_for("subprojects/dxbc-spirv/ir/ir.cpp"), {"dxvk-kosmickrisp"})

    def test_media_patches_reach_no_route(self):
        for project, name in (("dav1d", "0001-upstream-large-frame-tile-offsets.patch"),
                              ("gstreamer", "0005-upstream-parser-security-fixes.patch")):
            path = sr.ROOT / "patches" / project / name
            digest = sr.patch_identity.sha256(path)
            self.files[name, digest] = path
            self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].append(
                dict(id=name, sha256=digest))), set())

    def test_shared_inputs_reach_every_route(self):
        p = self.record["components"]["proton"]
        every = set(sr.ROUTES)
        for index in (3, 4):  # winevulkan, the Proton launcher
            self.assertEqual(self.changed(lambda r, i=index: r["components"]["proton"]["patches"].remove(p["patches"][i])), every)
        self.assertEqual(self.changed(lambda r: r["components"]["venus"]["patches"].append(dict(id="0099-venus.patch", sha256="3" * 64))), every)
        self.assertEqual(self.changed(lambda r: r["components"]["proton"].update(source_revision="9" * 40)), every)
        # A patch this checkout can't classify counts everywhere.
        self.assertEqual(self.changed(lambda r: r["components"]["proton"]["patches"].append(dict(id="0099-unknown.patch", sha256="4" * 64))), every)

    def test_venus_patches_without_shader_changes_keep_prepared_shaders_only_for_known_bytes(self):
        for name, source in (("0037-venus-specialize-descriptor-copies.patch", "vn_descriptor_set.c"),
                             ("0046-venus-query-result-order.patch", "vn_query_pool.c"),
                             ("0057-upstream-venus-26.2.8-fixes.patch", "vn_descriptor_set.c"),
                             ("0058-read-debug-options-in-order.patch", "vn_common.c")):
            with self.subTest(patch=name):
                path = sr.ROOT / "patches/mesa" / name
                digest = sr.patch_identity.sha256(path)
                entry = dict(id=name, sha256=digest)
                added = copy.deepcopy(self.record)
                added["components"]["venus"]["patches"].append(entry)
                before = self.routes(self.record)
                # An old record alone cannot establish which code changed.
                self.assertNotEqual(before, self.routes(added))
                self.files[name, digest] = path
                self.assertEqual(before, self.routes(added))
                self.assertIn(entry, added["components"]["venus"]["patches"])
                # A new body with the same filename must still invalidate every route.
                changed, edited = patch(self.temp.name, name, f"src/virtio/vulkan/{source}")
                self.files[name, edited["sha256"]] = changed
                entry.update(edited)
                after = self.routes(added)
                for route in sr.ROUTES:
                    self.assertNotEqual(before[route], after[route])

    def test_public_gitlink_form_and_recorded_identity_agree(self):
        public = copy.deepcopy(self.record)
        text = public["components"]["proton"].pop("submodules_lock_text")
        public["components"]["proton"]["submodule_revisions"] = sr.submodules({"submodules_lock_text": text})
        self.assertEqual(self.routes(public), self.routes(self.record))
        recorded = dict(self.record, shader_runtime=sr.identity(self.record, files=self.files))
        self.assertEqual(sr.of(recorded), recorded["shader_runtime"])
        with self.assertRaises(ValueError):
            sr.of(dict(self.record, shader_runtime={"schema_version": 1, "routes": {}}))


if __name__ == "__main__":
    unittest.main()
