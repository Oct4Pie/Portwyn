import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
# Opt-in previews with their own builders; not part of the runtime.
PREVIEW_ONLY = {'portwyn-overview'}


class RuntimeGuestInputs(unittest.TestCase):
    def test_every_guest_runtime_file_reaches_the_image(self):
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        missing = sorted(
            path.name for path in (ROOT / 'guest/runtime').iterdir()
            if path.is_file() and path.name not in PREVIEW_ONLY
            and f'guest/runtime/{path.name}' not in builder)
        self.assertEqual(missing, [])

    def test_developer_overlay_normalizes_after_its_last_install(self):
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        overlay = builder.split('# Everything below is developer-only', 1)[1].split(
            '"$e2fs_prefix/sbin/mke2fs"', 1)[0]
        self.assertIn('public_material.py" catalogue', overlay)
        self.assertNotIn('install -m 0644 "$project_dir/config/graphics-catalogue.toml"', overlay)
        self.assertGreater(overlay.index('public_material.py" guest-locks'),
                           overlay.index('"$stage/opt/portwyn/input-smoke"'))
        self.assertGreater(overlay.index('public_material.py" guest-locks'),
                           overlay.index('install_venus_guest'))
        self.assertIn('developer-trim-record.json', overlay)

    def test_window_control_starts_an_installed_exporter(self):
        control = (ROOT / 'guest/runtime/portwyn-window-control').read_text()
        self.assertIn("with_name('portwyn-window-export')", control)
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertTrue('/usr/local/bin/portwyn-window-export' in builder,
                        'the builder does not install portwyn-window-export')



class DesktopCompositorInputs(unittest.TestCase):
    """The capture labwc is the production compositor; the builder installs it."""
    PREFIX = '/opt/portwyn/labwc-capture-unqualified'

    def setUp(self):
        self.capture = (ROOT / 'tools/desktop/labwc-capture-candidate.Dockerfile').read_text()
        self.runtime = (ROOT / 'tools/containers/runtime-arm64.Dockerfile').read_text()
        self.builder = (ROOT / 'scripts/build-runtime-guest').read_text()

    def test_dockerfile_applies_every_wlroots_patch_in_order(self):
        wlroots = sorted(path.name for path in (ROOT / 'patches/wlroots').glob('[0-9][0-9][0-9][0-9]-*.patch'))
        self.assertEqual([path[:4] for path in wlroots], [f'{n:04d}' for n in range(1, len(wlroots) + 1)])
        applied = re.findall(r'patch --fuzz=0 -p1 < \.\./(\d{4}-\S+\.patch)', self.capture)
        self.assertEqual(applied, wlroots)
        self.assertIn('COPY --from=wlroots-patches ' + ' '.join(wlroots) + ' /candidate/', self.capture)

    def test_every_input_is_a_hashed_and_verified_build_input(self):
        sources = re.findall(r'patch --fuzz=0 -p1 < \.\./(\S+\.patch)', self.capture)
        sources += re.findall(r'cp \.\./(portwyn-\S+) ', self.capture)
        self.assertIn('labwc-capture-client-header-drag.patch', sources)
        self.assertIn('labwc-capture-background-pacing.patch', sources)
        self.assertIn('labwc-capture-xwayland-focus.patch', sources)
        verify = (ROOT / 'tools/build/verify_guest_binaries.py').read_text()
        hashed = self.builder.split("printf 'desktop_runtime:\\n'", 1)[1]
        for name in sources:
            wlroots = re.match(r'^\d{4}-', name)
            path = f'patches/wlroots/{name}' if wlroots else f'tools/desktop/{name}'
            with self.subTest(name=name):
                self.assertTrue((ROOT / path).is_file())
                self.assertIn(f'"{path if wlroots else name}"', verify)
                if wlroots:
                    self.assertIn('"$project_dir"/patches/wlroots/[0-9][0-9][0-9][0-9]-*.patch', hashed)
                else:
                    self.assertIn(f'"$project_dir/{path}"', hashed)
                if name.endswith('.patch'):
                    self.assertIn(f'"$project_dir/{path}"', self.builder.split('write_component desktop-compositor', 1)[1])
        self.assertIn('"$project_dir/tools/desktop/labwc-capture-candidate.Dockerfile"', hashed)

    def test_builder_installs_the_compositor_prefix(self):
        self.assertIn('ARG PORTWYN_LABWC_BUILD_BASE=', self.capture)
        self.assertIn(f'COPY --from=labwc-capture /out{self.PREFIX} {self.PREFIX}', self.runtime)
        self.assertIn('FROM ${PORTWYN_LABWC_CAPTURE_IMAGE} AS labwc-capture', self.runtime)
        self.assertIn('--build-context "wlroots-patches=$project_dir/patches/wlroots"', self.builder)
        self.assertIn('--file "$project_dir/tools/desktop/labwc-capture-candidate.Dockerfile"', self.builder)
        self.assertEqual(self.builder.count('--build-arg "PORTWYN_LABWC_CAPTURE_IMAGE=$labwc_capture_image"'), 2)
        self.assertIn('meson test -C build', self.capture)
        seed = (ROOT / 'tools/build/verify_desktop_seed.py').read_text()
        self.assertIn(f'"{self.PREFIX}/bin/labwc"', seed)
        self.assertIn('"/usr/bin/labwc"', seed)
        session = (ROOT / 'guest/runtime/portwyn-labwc-session').read_text()
        self.assertIn(f'capture_root={self.PREFIX}', session)

    def test_every_recorded_desktop_patch_is_verified(self):
        # Each stage lists its patches in source.sha256; the seed check must read all of them.
        verify = (ROOT / 'tools/build/verify_guest_binaries.py').read_text()
        recorded = set(re.findall(r'[\w.-]+\.patch', ' '.join(
            re.findall(r'sha256sum ((?:[^&>]|\\\n)*)>>? *\S*source\.sha256', self.runtime))))
        self.assertIn('wlroots-xwm-focus-revert-log.patch', recorded)
        applied = set(re.findall(r'patch (?:--fuzz=0 )?-p1 < (?:\.\./|/build/)(\S+\.patch)', self.runtime))
        self.assertEqual(applied - recorded, set())
        self.assertEqual([name for name in sorted(recorded) if f'"{name}"' not in verify], [])

    def test_no_desktop_patch_is_left_out(self):
        builders = [*(ROOT / 'tools').glob('*/*.Dockerfile'), *(ROOT / 'scripts/build/probe').iterdir()]
        applied = set(re.findall(r'patch (?:--fuzz=0 )?-p1 < \S*?([\w.-]+\.patch)',
                                 ''.join(path.read_text() for path in builders if path.is_file())))
        self.assertEqual({path.name for path in (ROOT / 'tools/desktop').glob('*.patch')} - applied, set())

    def test_xwayland_records_both_local_patches(self):
        verify = (ROOT / 'tools/build/verify_guest_binaries.py').read_text()
        stage = self.runtime.split(' AS xwayland-build\n', 1)[1].split('\nFROM ', 1)[0]
        patches = re.findall(r'patch --fuzz=0 -p1 < /build/(\S+\.patch)', stage)
        self.assertEqual(patches, ['xwayland-hidden-present.patch', 'xwayland-iconic-focus.patch'])
        for patch in patches:
            self.assertTrue((ROOT / 'tools/desktop' / patch).is_file())
            self.assertIn(patch, stage.split('sha256sum *.tar.xz ', 1)[1].split(' >', 1)[0])
            self.assertIn(f'"{patch}"', verify)
            self.assertIn(f'"$project_dir/tools/desktop/{patch}"',
                          self.builder.split('write_component_patches xwayland ', 1)[1].split('\n    write_', 1)[0])
            self.assertIn(f'"$project_dir/tools/desktop/{patch}"',
                          self.builder.split("printf 'desktop_runtime:\\n'", 1)[1])


    def test_the_fixed_pulse_server_replaces_debians(self):
        module = '/usr/lib/aarch64-linux-gnu/pipewire-0.3/libpipewire-module-protocol-pulse.so'
        name, patch = 'libpipewire-0.3-modules=1.4.2-1', 'tools/desktop/pipewire-second-recording.patch'
        stage = self.runtime.split(' AS pipewire-build\n', 1)[1].split('\nFROM ', 1)[0]
        self.assertIn('patch --fuzz=0 -p1 < /build/pipewire-second-recording.patch', stage)
        self.assertIn('pipewire_1.4.2-1.debian.tar.xz', stage)
        self.assertIn("libpipewire-0.3-0t64)\" = 1.4.2-1", stage)
        # Installed before, the package would overwrite it.
        user = self.runtime.split(' AS desktop-user\n', 1)[1]
        self.assertLess(user.index(name), user.index(f'COPY --from=pipewire-build /out{module} {module}'))
        component = self.builder.split('write_component pipewire 1.4.2-1 ', 1)[1].split('\n    labwc_capture=', 1)[0]
        self.assertIn(module, component)
        self.assertIn(patch, component)
        self.assertIn(patch, self.builder.split("printf 'desktop_runtime:\\n'", 1)[1])

    def test_developer_layer_keeps_the_normalized_compositor_record(self):
        # The dev package layer is extracted over the hashed stage.
        after = self.builder.split('tar -xf "$arm_dev_tar" -C "$stage"', 1)
        self.assertEqual(len(after), 2)
        self.assertIn('desktop-compositor.build.lock" "$capture_lock"', after[1].split('trim_runtime.py', 1)[0])


if __name__ == '__main__':
    unittest.main()
