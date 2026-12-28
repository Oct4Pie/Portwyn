"""The shell helpers every builder sources: pinned images, one SDK, one Cargo cache, no personal paths."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
IMAGE = 'example.org/builder@sha256:' + 'a' * 64


class BuildEnvironment(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()

    def stub(self, name, body):
        path = self.root / 'bin' / name
        path.parent.mkdir(exist_ok=True)
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def shell(self, script, **env):
        return subprocess.run(['/bin/sh', '-euc', script], capture_output=True, text=True, timeout=30,
                              env=dict(PATH=f'{self.root}/bin:' + os.environ['PATH'], HOME=str(self.root / 'home'),
                                       project_dir=str(ROOT)) | env)

    def test_a_pinned_image_is_fetched_once_and_must_be_the_one_named(self):
        script = f'. "$project_dir/scripts/lib/ensure-pinned-container-image"; ensure_pinned_container_image {IMAGE}'
        calls = self.root / 'calls'
        for present, digest, status, pulled in ((True, IMAGE, 0, False), (False, IMAGE, 0, True),
                                                (True, IMAGE.replace('a', 'b'), 1, False), (True, '', 1, False)):
            with self.subTest(present=present, digest=digest):
                calls.write_text('')
                self.stub('docker', f'echo "$1" >> {calls}\ncase "$*" in\n*--format*) echo "{digest}" ;;\n'
                                    f'"image inspect"*) exit {0 if present else 1} ;;\nesac')
                self.assertEqual(self.shell(script).returncode, status)
                self.assertEqual('pull' in calls.read_text().split(), pulled)

    def test_another_sdk_stops_the_build(self):
        script = '. "$project_dir/scripts/lib/macos-sdk"; {}portwyn_check_macos_sdk'
        self.stub('uname', 'echo Darwin')
        self.stub('xcrun', 'case "$*" in *path*) echo /sdk ;; *) echo 1.0 ;; esac')
        result = self.shell(script.format(''))
        self.assertEqual(result.returncode, 1)
        self.assertIn('Xcode has 1.0', result.stderr)
        self.assertEqual(self.shell(script.format('portwyn_macos_sdk=1.0; ')).returncode, 0)
        self.stub('xcrun', 'exit 1')
        self.assertIn('Xcode has none', self.shell(script.format('')).stderr)

    def cargo(self, **env):
        self.stub('rustc', 'echo /toolchain')
        result = self.shell('. "$project_dir/scripts/lib/cargo-cache-env"; '
                            'printf "%s\\n" "$CARGO_TARGET_DIR" "$CARGO_ENCODED_RUSTFLAGS" "$CFLAGS"', **env)
        self.assertEqual(result.returncode, 0, result.stderr)
        target, rust, c = result.stdout.split('\n')[:3]
        return target, rust.split('\x1f'), c

    def test_the_cargo_cache_is_outside_the_checkout_or_where_the_caller_says(self):
        home = str(self.root / 'home')
        self.assertEqual(self.cargo()[0], home + '/Library/Caches/Portwyn/cargo-target')
        self.assertEqual(self.cargo(CARGO_TARGET_DIR='/elsewhere')[0], '/elsewhere')
        self.assertEqual(self.cargo(CARGO_TARGET_DIR='target/x')[0], f'{ROOT}/target/x')

    def test_personal_paths_are_replaced_in_rust_and_c(self):
        home = str(self.root / 'home')
        _target, rust, c = self.cargo(RUSTFLAGS='-C opt-level=1')
        self.assertEqual(rust[:2], ['-C', 'opt-level=1'])
        # The last match wins, so the longer paths come later.
        order = [rust.index('--remap-path-prefix=' + mapping) for mapping in (
            f'{home}=/build/home', f'{home}/.cargo=/build/cargo', f'{ROOT}=/build/portwyn',
            f'{ROOT}/.cache=/build/work', '/toolchain=/build/rust')]
        self.assertEqual(order, sorted(order))
        for mapping in (f'{home}=/build/home', f'{ROOT}=/build/portwyn', f'{ROOT}/.cache=/build/work'):
            self.assertIn('-ffile-prefix-map=' + mapping, c.split())


if __name__ == '__main__':
    unittest.main()
