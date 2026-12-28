from __future__ import annotations

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()


import copy
from pathlib import Path
import re
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace

from tools.build import graphics_provenance as gate


class GraphicsProvenanceTests(unittest.TestCase):
    def test_extracted_archive_uses_its_own_pinned_patches_without_git(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(gate, 'ROOT', Path(directory)), \
                patch.object(gate.subprocess, 'check_output', side_effect=AssertionError('unexpected Git call')):
            root = gate.ROOT / 'patches'
            path = root / 'mesa' / 'test.patch'
            path.parent.mkdir(parents=True)
            path.write_text('--- a/test\n+++ b/test\n@@ -1 +1 @@\n-old\n+new\n')
            (root / 'mesa.toml').write_text(
                f'project = "mesa"\n[[patch]]\nfile = "test.patch"\ndigest = "{gate.pid(path)}"\n')
            self.assertEqual(gate.tracked_patches(), [path])
            path.write_text(path.read_text().replace('+new', '+changed'))
            with self.assertRaisesRegex(ValueError, 'patch mismatch'):
                gate.tracked_patches(untracked=True)
            path.unlink()
            with self.assertRaisesRegex(ValueError, 'inventory'):
                gate.tracked_patches()

    def test_production_kk_lock_needs_runtime_fixes_but_not_capture_tests(self):
        required = gate.recipe_patches('build-kosmickrisp-host')
        names = {p.name for p in required}
        self.assertFalse([name for name in names if name[:4] in ('0037', '0038', '0173', '0176', '0177', '0178', '0179')])
        for prefix in ('0172', '0174', '0180', '0183', '0225', '0226', '0227', '0228', '0229', '0230', '0231'):
            self.assertTrue(any(name.startswith(prefix) for name in names), prefix)
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / 'build.lock'
            lock.write_text('\n'.join(gate.pid(p) for p in required))
            record = gate.check_lock('kosmickrisp', lock, required)
            for p in required:
                self.assertEqual(record['patches'][str(p.relative_to(gate.ROOT))], gate.pid(p))
            lock.write_text('\n'.join(gate.pid(p) for p in required if not p.name.startswith('0183')))
            with self.assertRaisesRegex(ValueError, '0183'):
                gate.check_lock('kosmickrisp', lock, required)

    def test_every_host_component_is_reused_only_with_exactly_the_recipe_of_the_tree(self):
        for name, (builder, lockname, source_key, extra) in gate.HOST_COMPONENTS.items():
            script = gate.patch_manifest.builder_path(builder).read_text()
            pin = re.search(rf'^{source_key}=([a-f0-9]{{40}})$', script, re.MULTILINE)[1]
            patches = gate.recipe_patches(builder)
            # The manifests are the list; a series given by bare names counts too.
            listed = {gate.ROOT / 'patches' / project / patch['file']
                      for project, data in gate.patch_manifest.load(gate.ROOT).items()
                      for patch in data.get('patch', []) if patch['state'] == 'applied'
                      for use in patch.get('use', []) if use['builder'] == builder}
            self.assertEqual(set(patches), listed, name)
            self.assertIn(f'graphics_provenance.py" recipe {builder})', script, name)
            lines = [f'revision={pin}', f'recipe_sha256={gate.recipe(builder)}',
                     *(f'{gate.pid(p)}  {p}' for p in [*patches, *(gate.ROOT / e for e in extra)])]
            with self.subTest(name), tempfile.TemporaryDirectory() as directory:
                lock = Path(directory) / lockname
                lock.write_text('\n'.join(lines))
                self.assertEqual(gate.check_component(name, lock)['source_revision'], pin)
                broken = {'current source pin': lines[1:], 'other pins or flags': [lines[0], *lines[2:]],
                          'does not apply': [*lines, f'old_patch_sha256={"0" * 64}']}
                if patches:
                    broken['stale build'] = [line for line in lines if not line.endswith(str(patches[-1]))]
                for message, text in broken.items():
                    lock.write_text('\n'.join(text))
                    with self.assertRaisesRegex(ValueError, message):
                        gate.check_component(name, lock)
        self.assertEqual(len(gate.recipe_patches('build-dxmt-host')), 3)

    def test_recipe_follows_flags_and_sourced_scripts_but_not_comments(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(gate, 'ROOT', Path(directory)):
            builder = Path(directory) / 'scripts/build/host/build-x-host'
            helper = Path(directory) / 'scripts/lib/env'
            for path in (builder, helper):
                path.parent.mkdir(parents=True)
            (Path(directory) / 'patches').mkdir()
            builder.write_text('. "$project_dir/scripts/lib/env"\nflags=-O2\n')
            helper.write_text('minimum=26.0\n')
            first = gate.recipe('build-x-host')
            builder.write_text('# why\n\n. "$project_dir/scripts/lib/env"\nflags=-O2\n')
            self.assertEqual(gate.recipe('build-x-host'), first)
            helper.write_text('minimum=27.0\n')
            second = gate.recipe('build-x-host')
            builder.write_text('. "$project_dir/scripts/lib/env"\nflags=-O3\n')
            self.assertEqual(len({first, second, gate.recipe('build-x-host')}), 3)

    def test_runtime_manifest_tracks_the_venus_driver_patch_recipe(self):
        source = (gate.ROOT / 'scripts/build-runtime-guest').read_text()
        start = source.index('    write_component venus ')
        stop = source.index('    write_component dependencies ', start)
        published = set(re.findall(r'patches/mesa/[A-Za-z0-9_.-]+\.patch', source[start:stop]))
        required = {str(p.relative_to(gate.ROOT)) for p in
                    gate.recipe_patches('build-venus-guest')}
        self.assertTrue(required)
        self.assertFalse(required - published, sorted(required - published))

    def test_guest_venus_rejects_experimental_lock_even_with_all_required_patches(self):
        production = gate.recipe_patches('build-venus-guest')
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / 'build.lock'
            contents = '\n'.join(gate.pid(p) for p in production)
            lock.write_text(contents)
            gate.check_lock('embedded guest venus', lock, production)
            for filename in gate.VENUS_EXPERIMENTS:
                trial = gate.ROOT / 'patches/mesa' / filename
                self.assertNotIn(trial, production)
                lock.write_text(contents + '\n' + gate.pid(trial))
                with self.assertRaisesRegex(ValueError, 'experimental Venus'):
                    gate.check_lock('embedded guest venus', lock, production)

    def test_converter_builder_pins_match_reviewed_local_inputs(self):
        source = (gate.ROOT / "scripts/build/host/build-kosmickrisp-host").read_text()
        checked = 0
        for variable, relative in re.findall(r'^(\w+)="\$project_dir/([^"\n]+)"$', source, re.MULTILINE):
            expected = re.search(r'^' + variable + r'_sha256=([a-f0-9]{64})$', source, re.MULTILINE)
            path = gate.ROOT / relative
            if expected and path.is_file():
                self.assertEqual(gate.pid(path), expected[1], relative)
                checked += 1
        self.assertGreaterEqual(checked, 5)

    def test_guest_artifact_follows_image_symlinks_and_rejects_cycles(self):
        with patch.object(gate.subprocess, 'run', side_effect=[
                SimpleNamespace(stdout='Type: symlink\nFast link dest: "libdril_dri.so"\n'),
                SimpleNamespace(stdout='Type: symlink\nFast link dest: "../libgallium.so"\n'),
                SimpleNamespace(stdout='Type: regular\n')]):
            result = gate.resolve_seed_path(Path('debugfs'), Path('seed'), '/opt/zink/dri/zink_dri.so')
            self.assertEqual(result, '/opt/zink/libgallium.so')
        with patch.object(gate.subprocess, 'run', return_value=SimpleNamespace(
                stdout='Type: symlink\nFast link dest: "loop"\n')):
            with self.assertRaisesRegex(ValueError, 'too many symbolic links'):
                gate.resolve_seed_path(Path('debugfs'), Path('seed'), '/opt/loop')

    def test_old_lock_cannot_claim_new_patch(self):
        required = gate.recipe_patches('build-venus-guest')
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / 'build.lock'
            lock.write_text('\n'.join(gate.pid(p) for p in required if p.name[:4] != '0018'))
            with self.assertRaisesRegex(ValueError, '0018-venus-constructor-errors'):
                gate.check_lock('venus', lock, required)
            lock.write_text('\n'.join(gate.pid(p) for p in required))
            record = gate.check_lock('venus', lock, required)
            self.assertEqual(len(record['patches']), len(required))

    def test_artifact_bytes_must_match_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'libdriver.dylib'
            binary.write_bytes(b'current build')
            manifest = root / 'artifacts.sha256'
            manifest.write_text(f'{gate.sha(binary)}  {binary.name}\n')
            gate.check_artifacts(manifest, root)
            binary.write_bytes(b'stale build')
            with self.assertRaisesRegex(ValueError, 'artifact changed'):
                gate.check_artifacts(manifest, root)

    def test_renderer_embedded_dependency_manifest_has_its_own_base(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = [root / 'src/libvirglrenderer.1.dylib', root / 'server/virgl_render_server']
            for path in paths:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'current renderer')
            lock = root / 'portwyn-artifacts.lock'
            lock.write_text('\n'.join(f'{gate.pid(p)}  {p}' for p in paths)
                            + '\n' + '0' * 64 + '  lib/EGL.framework/Versions/A/EGL\n')
            self.assertEqual(len(gate.check_renderer_artifacts(lock, root)), 2)
            paths[0].write_bytes(b'changed renderer')
            with self.assertRaisesRegex(ValueError, 'artifact missing or changed'):
                gate.check_renderer_artifacts(lock, root)

    def test_embedded_lock_needs_the_exact_local_patch_even_with_duplicate_names(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            local = root / 'candidates/0012-example.patch'
            local.parent.mkdir()
            other = root / local.name
            local.write_text('local change')
            other.write_text('different change')
            with patch.object(gate, 'tracked_patches',
                              side_effect=lambda untracked=False: [local, other] if untracked else [other]):
                index = gate.guest_patch_index()
            self.assertEqual(index[other.name, gate.pid(other)], other)
            required = [index[local.name, gate.pid(local)]]
            self.assertEqual(required, [local])
            lock = root / 'build.lock'
            lock.write_text(gate.pid(other))
            with patch.object(gate, 'ROOT', root), self.assertRaisesRegex(ValueError, 'stale build'):
                gate.check_lock('embedded guest zink', lock, required)

    def test_guest_record_rejects_missing_constructor_and_zink_map_fixes(self):
        pin = gate.re.search(r'guest_mesa_stable_revision=(\w+)',
                            (gate.ROOT / 'config/guest-mesa-stable.env').read_text())[1]
        def patches(builder, excluded):
            return [{'id': p.name, 'sha256': gate.pid(p)}
                    for p in gate.recipe_patches(builder) if p.name[:4] not in excluded]
        record = {'schema_version': 1, 'components': {
            'venus': {'source_revision': pin, 'patches': patches('build-venus-guest', ('0010',))},
            'zink': {'source_revision': pin, 'patches': patches('build-zink-guest', ('0004', '0006', '0009'))},
            'zink-desktop': {'patches': patches('build-zink-guest', ('0005', '0009', '0014'))},
        }}
        baseline = copy.deepcopy(record)
        for filename in gate.VENUS_EXPERIMENTS:
            trial = gate.ROOT / 'patches/mesa' / filename
            experimental = copy.deepcopy(record)
            experimental['components']['venus']['patches'].append(
                {'id': trial.name, 'sha256': gate.pid(trial)})
            with self.assertRaisesRegex(ValueError, 'experimental Venus'):
                gate.check_guest_record(experimental)
        baseline_pin = re.search(r'mesa_revision=([a-f0-9]{40})',
                                 (gate.ROOT / 'scripts/build/guest/build-venus-guest').read_text())[1]
        baseline['components']['venus'] = {'source_revision': baseline_pin,
                                           'patches': patches('build-venus-guest', ('0011',))}
        baseline['components']['zink'] = {'source_revision': baseline_pin,
                                          'patches': patches('build-zink-guest', ('0004', '0006'))}
        gate.check_guest_record(baseline)
        slab = gate.ROOT / 'patches/mesa/candidates/0012-zink-mappable-slab-alignment.patch'
        record['components']['zink-desktop']['patches'].append({'id': slab.name, 'sha256': gate.pid(slab)})
        gate.check_guest_record(record)
        baseline['components']['zink-desktop'] = record['components']['zink-desktop']
        with self.assertRaisesRegex(ValueError, 'different source pin'):
            gate.check_guest_record(baseline)
        for component, number in (('venus', '0018'), ('zink', '0014'), ('zink-desktop', '0012')):
            old = copy.deepcopy(record)
            old['components'][component]['patches'] = [p for p in old['components'][component]['patches']
                                                       if not p['id'].startswith(number)]
            with self.assertRaisesRegex(ValueError, number):
                gate.check_guest_record(old)
        for change, message in [('source', 'unknown source'), ('desktop', '0006'), ('neptune', '0001')]:
            old = copy.deepcopy(record)
            if change == 'source':
                old['components']['venus']['source_revision'] = '0' * 40
            elif change == 'desktop':
                old['components']['zink-desktop']['patches'] = []
            else:
                old['components']['neptune'] = {'source_revision': gate.re.search(
                    r'write_component neptune ([a-f0-9]{40})',
                    (gate.ROOT / 'scripts/build-runtime-guest').read_text())[1], 'patches': []}
            with self.assertRaisesRegex(ValueError, message):
                gate.check_guest_record(old)
        old = copy.deepcopy(record)
        old['components']['proton'] = {'source_revision': '0' * 40}
        with self.assertRaisesRegex(ValueError, 'Proton: stale source pin'):
            gate.check_guest_record(old)
        old = copy.deepcopy(record)
        old['distribution_packages'] = {'libgl1-mesa-dri': {'Version': 'old'}}
        with self.assertRaisesRegex(ValueError, 'stale distribution graphics package'):
            gate.check_guest_record(old)


    def test_exp11_proton_builder_pins_applies_and_records_each_patch(self):
        source = (gate.ROOT / 'scripts/build-proton-guest').read_text()
        block = re.search(r'elif test "\$profile" = exp11-candidate; then\n(.*?)\nfi\n', source, re.DOTALL)[1]
        pins = re.findall(r'^\s*(\w+_patch)="\$project_dir/(patches/[\w./-]+\.patch)"\n'
                          r'\s*\1_sha256=([0-9a-f]{64})$', block, re.MULTILINE)
        self.assertIn('wine_scaler_filter_patch', {name for name, _, _ in pins})
        self.assertIn('winebus_idle_patch', {name for name, _, _ in pins})
        self.assertIn('winewayland_vulkan_patch', {name for name, _, _ in pins})
        self.assertIn('vkd3d_stage_patch', {name for name, _, _ in pins})
        for name, path, digest in pins:
            with self.subTest(patch=path):
                self.assertEqual(gate.pid(gate.ROOT / path), digest)
                if not name.startswith(('wine_', 'winebus_')):
                    continue
                for needle in (f'apply "${name}"', f'apply --reverse "${name}"', f'{name}_applied=1',
                               f'grep -Fqx "{name}_sha256=${name}_sha256" "$lock"',
                               f"printf '{name}_sha256=%s\\n' \"${name}_sha256\""):
                    self.assertIn(needle, source)

    def test_proton_patch_manifest_tracks_the_selected_bundle(self):
        pin = gate.re.search(r'guest_mesa_stable_revision=(\w+)',
                            (gate.ROOT / 'config/guest-mesa-stable.env').read_text())[1]
        def patches(builder, excluded):
            return [{'id': p.name, 'sha256': gate.pid(p)}
                    for p in gate.recipe_patches(builder) if p.name[:4] not in excluded]
        base = {'schema_version': 1, 'components': {
            'venus': {'source_revision': pin, 'patches': patches('build-venus-guest', ('0010', '0007', '0008'))},
            'zink': {'source_revision': pin, 'patches': patches('build-zink-guest', ('0004', '0006', '0009'))},
        }}
        script = (gate.ROOT / 'scripts/build-runtime-guest').read_text().replace('\\\n', ' ')
        all_paths = []
        for arguments in gate.re.findall(r'write_component_patches proton\s+([^\n]+)', script):
            all_paths += [gate.ROOT / p for p in gate.re.findall(r'patches/[\w./-]+\.patch', arguments)]
        pins = gate.re.findall(r'^\s*revision=([a-f0-9]{40})$',
                              (gate.ROOT / 'scripts/build-proton-guest').read_text(), gate.re.MULTILINE)
        stable = {'0008-dxvk-flush-cache-on-last-reference.patch',
                  '0005-legacy-limiter-deadline-wait.patch',
                  '0023-vkd3d-bounded-frame-overlap.patch'}
        exp11 = {'0024-dxvk-drain-partial-cache-batch.patch',
                 '0004-presenter-deadline-wait.patch',
                 '0023-vkd3d-overlap-frame-limiter.patch',
                 '0025-vkd3d-frame-deadline-wait.patch',
                 '0026-wine-register-first-socket-completion.patch',
                 '0027-wine-coalesce-x11-iconify.patch',
                 '0028-wine-follow-fullscreen-output-resize.patch',
                 '0029-wine-nearest-scaling-whole-ratios.patch',
                 '0030-winebus-idle-controller-wait.patch',
                 '0031-winewayland-vulkan-parent-and-scale.patch',
                 '0032-vkd3d-reuse-independent-stages.patch',
                 '0038-wine-cheaper-arm64ec-calls.patch',
                 '0039-upstream-vkd3d-common-state-transitions.patch',
                 '0040-wine-backports.patch',
                 '0041-wine-free-emulator-stack.patch',
                 '0042-wine-retry-reads-into-code-pages.patch',
                 '0043-wine-flush-instruction-cache.patch',
                 '0044-wine-flush-when-notification-list-is-full.patch',
                 '0045-wine-skip-empty-wait-queues.patch',
                 '0046-wine-arm64-string-functions.patch',
                 '0047-wine-scan-each-import-once.patch',
                 '0048-wine-audio-and-source-reader-fixes.patch',
                 '0049-wine-registry-flush-size.patch',
                 '0050-wine-window-app-id.patch',
                 '0051-wine-missing-memory-budget.patch',
                 '0053-wine-write-through-emulator-traps.patch',
                 '0054-wine-client-surface-double-free.patch',
                 '0055-wine-keep-32-bit-alerts.patch',
                 '0056-wine-fullscreen-monitors-support.patch',
                 '0057-wine-scan-imports-with-a-list.patch',
                 '0060-wine-internal-paint-count.patch',
                 '0061-wine-keyed-mutex-semaphore-values.patch',
                 '0062-upstream-heap-delay-games.patch',
                 '0063-upstream-flipped-text-and-except-target.patch',
                 '0064-wine-keep-x87-state-in-contexts.patch',
                 '0065-wine-pause-stopped-recordings.patch',
                 '0066-wine-protect-large-ranges-faster.patch',
                 '0006-upstream-fixes.patch',
                 '0007-d3d9-fixes-and-automatic-limit.patch',
                 '0008-upstream-december-fixes.patch'}
        fex2610 = {'0009-dxvk-seq-cst-cache-flush.patch'}
        bundles = (stable, fex2610, exp11)
        profile_only = stable | exp11 | fex2610
        self.assertEqual(len(pins), len(bundles))
        for revision, profile in zip(pins, bundles):
            with self.subTest(revision=revision):
                record = copy.deepcopy(base)
                omitted = profile_only - profile
                wanted = [p for p in all_paths if p.name not in omitted]
                record['components']['proton'] = {'source_revision': revision,
                    'patches': [{'id': p.name, 'sha256': gate.pid(p)} for p in wanted]}
                gate.check_guest_record(record)
                for name in ({p.name for p in wanted if p.name[:4] in ('0010', '0011', '0012')} | profile):
                    old = copy.deepcopy(record)
                    old['components']['proton']['patches'] = [
                        p for p in old['components']['proton']['patches'] if p['id'] != name]
                    with self.assertRaisesRegex(ValueError, re.escape(name)):
                        gate.check_guest_record(old)
                for name in omitted:
                    wrong = copy.deepcopy(record)
                    other = next(p for p in all_paths if p.name == name)
                    wrong['components']['proton']['patches'].append({'id': other.name, 'sha256': gate.pid(other)})
                    with self.assertRaisesRegex(ValueError, 'different source pin'):
                        gate.check_guest_record(wrong)


if __name__ == '__main__':
    unittest.main()
