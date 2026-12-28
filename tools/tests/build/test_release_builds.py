"""Every part we ship is an optimised build, with asserts off unless listed here."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]

# The project's own meson.build sets b_ndebug=if-release: file, text in the command.
OFF_IN_PROJECT = {
    'build-dxmt-host': '', 'build-kosmickrisp-host': '', 'build-neptune-guest': '', 'build-venus-guest': '',
    'build-venus-host': '', 'build-virgl-cgl-host': '"$source_dir"', 'build-zink-guest': '',
    'build_linux_games.py': '',
}
# virglrenderer's meson.build sets buildtype=release.
RELEASE_IN_PROJECT = {'build-venus-host'}
# Nothing to compile: headers and protocol files.
DATA_ONLY = ('$headers_dir', 'protocols/build')
# (file, text in the configure command): why its asserts stay.
KEPT = {
    ('build-epoxy-host', '"$source_dir"'): 'one check, when a function is missing',
    ('build-virgl-cgl-host', '"$epoxy_source"'): 'one check, when a function is missing',
    ('build-glib-host', ''): 'only libslirp uses it',
    ('build-slirp-host', ''): 'they check packets from Linux',
    ('labwc-capture-candidate.Dockerfile', ''): 'upstream ships them; no hot path',
    ('runtime-arm64.Dockerfile', 'fallback-for=wlroots'): 'upstream ships them; no hot path',
    ('runtime-arm64.Dockerfile', '/opt/portwyn/sfwbar'): 'upstream ships them; no hot path',
}
# Never in the app or the runtime.
NOT_SHIPPED = {
    'build-gl-cts-guest', 'build-vulkan-cts', 'build-vkd3d-proton-candidate', 'build-moltenvk-zink-candidate',
    'build-zink-moltenvk-guest-candidate', 'build-labwc-window-control', 'labwc-window-control.Dockerfile',
    'ordered-replay-builder.Dockerfile', 'build-linux-16k',
}
# Not Meson or CMake: text the builder must have.
OTHER = {
    'build-earlyoom': 'desktop/earlyoom', 'build-ext4-tools-host': 'build_ext4_tools.py',
    'build-ext4-tools-linux': 'configure_args', 'build-guest-control': '--release',
    'build-labwc-capture-candidate': 'labwc-capture-candidate.Dockerfile',
    'build-labwc-guest': 'runtime-arm64.Dockerfile', 'build-legacy-compat': '-O2',
    'build-linux-4k': 'linux-kernel-builder', 'build-linux-games': 'build_linux_games.py',
    'build-moltenvk-host': '-configuration Release', 'build-native-media': '--disable-debug',
    'build-prewarm-guest': 'build_prewarm_guest.py', 'build-proton-media': '--disable-debug',
    'build-proton-media-plugins': '-shared -fPIC -O2', 'build-proton-media-wine': 'make',
}
NO_COMPILE = {
    'build-bootstrap-guest', 'build-runtime-initrd', 'build-x86-rootfs', 'fetch-alpine-bootstrap',
    'install-alpine-apks', 'stage-steam-arm64',
}
# The start of a command: at a line or after && or |.
MESON = re.compile(r'''^(?:.*&& |.*\|\| )?(?:LDFLAGS=\S+ |CFLAGS=.* )?\S*meson"? setup |run\('meson', 'setup',''')
CMAKE = re.compile(r'^(?:.*&& )?cmake (?!--)')


def commands(text):
    """Shell commands on one line each; Dockerfiles have comments inside them."""
    text = re.sub(r'^\s*#.*\n', '', text, flags=re.M)
    return [re.sub(r'\s+', ' ', line).strip() for line in re.sub(r'\\\n', ' ', text).splitlines()]


def problems(name, text):
    found = []
    # The Python builder passes a list; its options are above the call.
    whole = name.endswith('.py')
    for command in commands(text):
        for part in command.split(' && '):
            options = text if whole else part
            if MESON.search(part):
                if any(data in part for data in DATA_ONLY):
                    continue
                if name not in RELEASE_IN_PROJECT and not re.search(
                        r'--buildtype[= ]"?(?:release\b|\$build_type)', options):
                    found.append(f'{name}: not a release build: {part[:90]}')
                off = re.search(r'-Db_ndebug=(?:true|if-release)\b', options) or OFF_IN_PROJECT.get(name, '\n') in part
                if not off and not any(name == file and key in part for file, key in KEPT):
                    found.append(f'{name}: asserts stay on: {part[:90]}')
            elif CMAKE.search(part) and '-DCMAKE_BUILD_TYPE=Release' not in options:
                if not any(data in part for data in DATA_ONLY):
                    found.append(f'{name}: not a release build: {part[:90]}')
    return found


def builders():
    files = [path for folder in ('scripts/build/guest', 'scripts/build/host')
             for path in sorted((ROOT / folder).iterdir()) if path.is_file()]
    files += sorted((ROOT / 'tools').glob('containers/*Dockerfile'))
    files += sorted((ROOT / 'tools').glob('desktop/*Dockerfile'))
    return files + [ROOT / 'tools/build/build_linux_games.py', ROOT / 'tools/build/build_prewarm_guest.py']


class ReleaseBuilds(unittest.TestCase):
    def test_shipped_parts_are_release_builds_without_asserts(self):
        self.assertEqual([row for path in builders() if path.name not in NOT_SHIPPED
                          for row in problems(path.name, path.read_text())], [])

    def test_every_builder_is_covered(self):
        for path in builders()[:-2]:
            if path.name in NOT_SHIPPED | NO_COMPILE or path.suffix == '.Dockerfile':
                continue
            text = path.read_text()
            with self.subTest(path.name):
                if path.name in OTHER:
                    self.assertIn(OTHER[path.name], text)
                else:
                    self.assertTrue(any(MESON.search(part) or CMAKE.search(part) for command in commands(text)
                                        for part in command.split(' && ')),
                                    'say in this test how it is built')

    def test_no_row_is_left_over(self):
        names = {path.name for path in builders()}
        listed = set(OFF_IN_PROJECT) | RELEASE_IN_PROJECT | NO_COMPILE | set(OTHER) | {file for file, _ in KEPT}
        self.assertEqual(sorted(listed - names), [])

    def test_kosmickrisp_is_release_unless_asked(self):
        self.assertIn('build_type=${PORTWYN_KOSMICKRISP_BUILD_TYPE:-release}',
                      (ROOT / 'scripts/build/host/build-kosmickrisp-host').read_text())
        for path in sorted((ROOT / 'scripts/build/app').iterdir()):
            self.assertNotIn('KOSMICKRISP_BUILD_TYPE', path.read_text(), path.name)

    def test_proton_builds_its_translators_without_asserts(self):
        text = (ROOT / 'scripts/build-proton-guest').read_text()
        makes = [command for command in commands(text) if re.search(r'\bredist\b', command) and ' make ' in command]
        self.assertTrue(makes)
        for command in makes:
            self.assertIn('DXVK_MESON_ARGS=-Db_ndebug=true', command)
            self.assertIn('VKD3D_PROTON_MESON_ARGS=-Db_ndebug=true', command)
        self.assertNotIn('UNSTRIPPED_BUILD', text)

    def test_debug_data_stays_out_of_the_runtime_and_the_app(self):
        self.assertRegex((ROOT / 'scripts/build-runtime-guest').read_text(),
                         r'trim_runtime\.py" --root "\$stage"')
        self.assertIn('/usr/bin/strip -S "$artifact"', (ROOT / 'scripts/build/app/build-macos-app').read_text())

    def test_the_check_sees_a_debug_build(self):
        name = 'build-neptune-guest'
        text = (ROOT / 'scripts/build/guest' / name).read_text()
        self.assertEqual(len(problems(name, text.replace(' --buildtype=release', ''))), 4)
        text = (ROOT / 'scripts/build/guest/build-dxvk-compat').read_text()
        self.assertEqual(len(problems('build-dxvk-compat', text.replace(' -Db_ndebug=true', ''))), 1)
        self.assertEqual(len(problems('new', 'cmake -S a -B b\n')), 1)


if __name__ == '__main__':
    unittest.main()
