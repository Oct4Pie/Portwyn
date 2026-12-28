"""gamemoderun, mangohud and gamescope in Steam's Launch Options start the game."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / 'guest/runtime/portwyn-launch-option'
NAMES = ('gamemoderun', 'mangohud', 'gamescope')


class LaunchOptions(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='launch option ')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        shutil.copy(SOURCE, self.root / SOURCE.name)
        for name in NAMES:
            (self.root / name).symlink_to(SOURCE.name)
        self.game = self.root / 'Spiel \u30b2\u30fc\u30e0'
        self.game.write_text('#!/bin/sh\nprintf "%s\\n" "${EXTRA-}" "$@"\nexit 7\n')
        self.game.chmod(0o755)
        self.env = dict(PATH=str(self.root) + ':/usr/bin:/bin')

    def run_line(self, *line):
        return subprocess.run([str(self.root / line[0]), *line[1:]], env=self.env,
                              capture_output=True, text=True, timeout=10)

    def test_the_game_gets_its_own_arguments_and_status(self):
        game = str(self.game)
        icon = self.root / 'cursor.png'
        icon.write_bytes(b'')
        arguments = ['run', 'C:\\Game Files\\a.exe', '', '--', '-f', '$HOME *']
        for line, skipped in (
                (['gamemoderun', game], ['gamemoderun']),
                (['mangohud', '--dlsym', game], ['mangohud']),
                (['gamescope', '-w', '1920', '-f', '--cursor', str(icon), '--', game], ['gamescope']),
                (['gamescope', '-W', '2560', '-f', game], ['gamescope']),
                (['gamescope', '-f', '--', 'gamemoderun', 'mangohud', game], ['gamescope', 'gamemoderun', 'mangohud']),
                (['mangohud', 'gamescope', '--', game], ['mangohud', 'gamescope'])):
            with self.subTest(line=line):
                result = self.run_line(*line, *arguments)
                self.assertEqual(result.returncode, 7, result.stderr)
                self.assertEqual(result.stdout.splitlines(), ['', *arguments])
                self.assertEqual(result.stderr.splitlines(),
                                 ['PORTWYN_LAUNCH_OPTION_SKIPPED:' + name for name in skipped])

    def test_env_after_gamescope_still_works(self):
        result = self.run_line('gamescope', '-f', '--', 'env', 'EXTRA=1', str(self.game), 'run')
        self.assertEqual(result.stdout.splitlines(), ['1', 'run'])

    def test_no_game_is_an_error(self):
        for line in (['gamemoderun'], ['mangohud', '--version'], ['gamescope', '--help'], ['gamescope', '-f', '--']):
            with self.subTest(line=line):
                result = self.run_line(*line)
                self.assertEqual(result.returncode, 1)
                self.assertIn("isn't part of Portwyn", result.stderr)

    def test_the_image_has_all_three(self):
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertTrue(os.access(SOURCE, os.X_OK))
        self.assertEqual(builder.count('guest/runtime/portwyn-launch-option"'), 2)  # Installed, and in the lock.
        self.assertIn('/usr/local/bin/portwyn-launch-option \\\n', builder)
        links = re.search(r'for name in ([a-z ]+); do\n    ln -sfn portwyn-launch-option "\$stage/usr/local/bin/\$name"', builder)
        self.assertEqual(tuple(links[1].split()), NAMES)


if __name__ == '__main__':
    unittest.main()
