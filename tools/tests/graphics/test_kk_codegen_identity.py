import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import unittest
from tools.build.kk_codegen_identity import identity, builder_identity


class CodegenIdentity(unittest.TestCase):
    def test_future_headers_are_pinned_and_bound(self):
        from tools.build.kk_codegen_identity import codegen_digest, sha
        root = Path(__file__).resolve().parents[3]
        records = {r["path"]: r for r in builder_identity()["records"]}
        builder = (root / "scripts/build/host/build-kosmickrisp-host").read_text().splitlines()
        for stem in ("pipeline_future", "msc_futures"):
            name = f"tools/kk_{stem}.h"
            data = (root / name).read_bytes()
            self.assertIn(f"{stem}_source_sha256=" + sha(data), builder)
            self.assertEqual(records[name]["sha256"], sha(data))
            self.assertEqual(records[name]["codegen_sha256"], sha(data))
            edited = data.replace(b"return result;", b"return 0;")
            self.assertNotEqual(edited, data)
            self.assertEqual(codegen_digest(name, edited), sha(edited))

    def test_startup_wait_preserves_shader_keys_only(self):
        from tools.build.kk_codegen_identity import STARTUP_WAIT, codegen_bytes, sha
        name = "tools/kk_draw_skip.h"
        current = (Path(__file__).resolve().parents[3] / name).read_bytes()
        previous = "5fae97b36cf3aeb2a7e5bb81dbacb9368c7c5e92bd80827265d088e20bedcc46"
        self.assertEqual(sha(codegen_bytes(name, current)), previous)
        record = next(r for r in builder_identity()['records'] if r['path'] == name)
        self.assertEqual(record['sha256'], sha(current))
        self.assertNotEqual(record['sha256'], previous)
        for changed in (current + STARTUP_WAIT, current.replace(b'<= 2)', b'<= 3)')):
            self.assertEqual(codegen_bytes(name, changed), changed)

    def test_packed_draw_candidate_has_a_separate_build_identity(self):
        path = "patches/kosmickrisp/candidates/packed-msc-draw-record.patch"
        normal = builder_identity()
        self.assertNotIn(path, dict(normal["inputs"]))
        # Source distributions omit the entire experimental patch directory.
        candidate_path = Path(__file__).resolve().parents[3] / path
        if not candidate_path.parent.exists():
            with self.assertRaises(FileNotFoundError) as error:
                builder_identity(packed_draw_candidate=True)
            self.assertEqual(Path(error.exception.filename), candidate_path)
            return
        candidate = builder_identity(packed_draw_candidate=True)
        self.assertIn(path, dict(candidate["inputs"]))
        self.assertNotEqual(normal["codegen_identity"], candidate["codegen_identity"])

    def test_stride_candidate_changes_only_its_own_identity(self):
        path = "patches/kosmickrisp/candidates/msc-binding-stride.patch"
        normal = builder_identity()
        self.assertNotIn(path, dict(normal["inputs"]))
        with self.assertRaises(ValueError):
            builder_identity(packed_draw_candidate=True, vertex_stride_candidate=True)
        candidate_path = Path(__file__).resolve().parents[3] / path
        if not candidate_path.parent.exists():
            with self.assertRaises(FileNotFoundError) as error:
                builder_identity(vertex_stride_candidate=True)
            self.assertEqual(Path(error.exception.filename), candidate_path)
            return
        packed = builder_identity(packed_draw_candidate=True)
        stride = builder_identity(vertex_stride_candidate=True)
        self.assertNotIn(path, dict(packed["inputs"]))
        self.assertEqual(dict(stride["inputs"]).keys(), dict(normal["inputs"]).keys() | {path})
        self.assertEqual(len({b["codegen_identity"] for b in (normal, packed, stride)}), 3)

    def test_builder_passes_identity_to_c_and_objc(self):
        from pathlib import Path
        builder = (Path(__file__).resolve().parents[3] / 'scripts/build/host/build-kosmickrisp-host').read_text()
        for flags in ('CFLAGS', 'OBJCFLAGS'):
            self.assertIn(f'{flags}="${flags} -DPORTWYN_KK_CODEGEN_ID=$codegen_identity"', builder)

    def test_source_disk_reuse_keeps_game_codegen_identity(self):
        import subprocess
        from pathlib import Path
        from tools.build.kk_codegen_identity import codegen_bytes, METAL_SOURCE_DISK_REPLACEMENTS
        root = Path(__file__).resolve().parents[3]
        name = 'tools/portwyn_metal4_cache.h'
        now = (root / name).read_bytes()
        before = now
        for new, old in METAL_SOURCE_DISK_REPLACEMENTS:
            before = before.replace(new.replace(b'source-libraries-v1', b'source-libraries-v2'), old)
        self.assertNotEqual(before, now)
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        for new, _ in METAL_SOURCE_DISK_REPLACEMENTS:
            new = new.replace(b'source-libraries-v1', b'source-libraries-v2')
            self.assertEqual(now.count(new), 1)
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(
            b'portwyn_metal4_source_disk_report(self);', b'portwyn_metal4_source_disk_report(other);')))
        current = builder_identity()
        inputs = {r['path']: (root/r['path']).read_bytes() for r in current['records']
                  if r['path'] != 'patches/kosmickrisp/0183-msc-long-vertex-ssbo-loops.patch'}
        classes = {r['path']: r['classification'] for r in current['records']}
        expected = '0b333959c3cd0c84c24143994fd93a08c8f51200d1b469ac7f2d099f7df51f51'
        self.assertEqual(identity(current['mesa_revision'], current['converter_sha256'],
                                  inputs, classes)['codegen_identity'], expected)
        self.assertEqual(current['codegen_identity'], expected)
        self.assertEqual(classes['patches/kosmickrisp/0183-msc-long-vertex-ssbo-loops.patch'], 'shader-local')

    def test_diagnostics_stay_stable_but_codegen_context_and_hunks_are_bound(self):
        original = {"code.patch": b"Subject: x\n--- a/code.c\n+++ b/code.c\n@@ -1 +1 @@\n context log a\n-old();\n+new();\n",
                    "log.patch": b"--- a/log.c\n+++ b/log.c\n+log(1);\n"}
        changed = {**original, "log.patch": original["log.patch"].replace(b"log(1)", b"log(2)")}
        a = identity("mesa", "converter", original, {"log.patch": "diagnostic"})
        b = identity("mesa", "converter", changed, {"log.patch": "diagnostic"})
        self.assertEqual(a["codegen_identity"], b["codegen_identity"])
        self.assertNotEqual(a["records"], b["records"])
        for old,new in ((b'context log a',b'context log b'),(b'@@ -1 +1 @@',b'@@ -10 +10 @@')):
            context={**original,'code.patch':original['code.patch'].replace(old,new)}
            self.assertNotEqual(a['codegen_identity'],identity('mesa','converter',context,{'log.patch':'diagnostic'})['codegen_identity'])
        # The header describes the patch; editing it changes no identity or record.
        header = {k: b"Subject: rewritten\n\nWhy it changes.\n\n" + v for k, v in original.items()}
        c = identity("mesa", "converter", header, {"log.patch": "diagnostic"})
        self.assertEqual(a["codegen_identity"], c["codegen_identity"])
        self.assertEqual(a["records"], c["records"])
        changed["code.patch"] += b"+different();\n"
        self.assertNotEqual(a["codegen_identity"], identity("mesa", "converter", changed, {"log.patch": "diagnostic"})["codegen_identity"])

    def test_new_patch_converter_revision_format_are_bound(self):
        a = identity("mesa", "converter", {}, {})["codegen_identity"]
        for revision, converter, inputs in [("mesa2", "converter", {}), ("mesa", "converter2", {}), ("mesa", "converter", {"new.patch": b"--- a/x\n+code"})]:
            self.assertNotEqual(a, identity(revision, converter, inputs, {})["codegen_identity"])

    def test_real_builder_classifies_every_input_and_context_only_0149_change(self):
        import re
        from pathlib import Path
        root = Path(__file__).resolve().parents[3]
        from tools.lib import patch_manifest
        source = patch_manifest.expand(root / "scripts/build/host/build-kosmickrisp-host")
        classes = dict(re.findall(r'^# codegen-class: (\S+) (\S+)$', source, re.M))
        result = builder_identity()
        self.assertGreater(len(result["records"]), 100)
        self.assertTrue(all(r["path"] in classes for r in result["records"]))
        from tools.build.kk_codegen_identity import codegen_bytes
        import subprocess
        now = (root / "patches/kosmickrisp/0149-msc-pipeline-futures.patch").read_bytes()
        name='patches/kosmickrisp/0149-msc-pipeline-futures.patch'
        self.assertEqual(codegen_bytes(name,now),codegen_bytes(name,now.replace(b'char line[320]',b'char line[321]')))
        self.assertNotEqual(codegen_bytes(name,now),codegen_bytes(name,now.replace(b'vk_graphics_state.h',b'other_state.h')))

    def test_metal_async_serializer_guard_keeps_cache_identity(self):
        import subprocess
        from pathlib import Path
        from tools.build.kk_codegen_identity import codegen_bytes, METAL_ASYNC_SERIALIZER_GUARD
        root = Path(__file__).resolve().parents[3]
        name = 'tools/portwyn_metal4_cache.h'
        now = (root / name).read_bytes()
        self.assertEqual(now.count(METAL_ASYNC_SERIALIZER_GUARD), 1)
        before = now.replace(METAL_ASYNC_SERIALIZER_GUARD, b'')
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        edited = now.replace(b'tasks->asynchronous = NO;', b'tasks->asynchronous = YES;')
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, edited))
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(b'portwyn_metal4_source_key', b'portwyn_metal4_other_key')))


    def test_metal_capture_hooks_keep_cache_identity(self):
        import re
        import subprocess
        from pathlib import Path
        from tools.build.kk_codegen_identity import codegen_bytes, METAL_CAPTURE_HOOKS, METAL_SOURCE_DISK_REPLACEMENTS, builder_identity
        root = Path(__file__).resolve().parents[3]
        name = 'tools/portwyn_metal4_cache.h'
        now = (root / name).read_bytes()
        # Builds before the capture hooks, with the same source-disk code.
        before = now
        for new, old in METAL_SOURCE_DISK_REPLACEMENTS:
            before = before.replace(new.replace(b'source-libraries-v1', b'source-libraries-v2'), old)
        for hook, count in METAL_CAPTURE_HOOKS:
            self.assertEqual(now.count(hook), count, hook)
            before = before.replace(hook, b'')
        self.assertEqual(codegen_bytes(name, before), codegen_bytes(name, now))
        # A hook moved, duplicated or dropped keeps every hook in the identity.
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now.replace(
            b'   portwyn_metal4_capture_binary(cache, desc);\n', b'', 1)))
        self.assertNotEqual(codegen_bytes(name, before), codegen_bytes(name, now + METAL_CAPTURE_HOOKS[1][0]))
        records = {r['path']: r for r in builder_identity()['records']}
        self.assertEqual(records['tools/portwyn_metal4_capture.h']['classification'], 'diagnostic')
        builder = (root / 'scripts/build/host/build-kosmickrisp-host').read_text()
        pinned = re.search(r'^metal_capture_header_sha256=(\w+)$', builder, re.M)[1]
        self.assertEqual(pinned, records['tools/portwyn_metal4_capture.h']['sha256'])
        self.assertIn('bridge/portwyn_metal4_capture.h"', builder)


if __name__ == "__main__":
    unittest.main()
