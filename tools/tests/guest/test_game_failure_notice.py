"""A failed standalone launch never leaves an xterm over the desktop."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class GameFailureNoticeTests(unittest.TestCase):
    def test_recovery_exit_keeps_its_status_without_a_terminal(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / 'unrelated-game.exe'
            target.touch()
            helpers = root / 'bin'
            helpers.mkdir()
            proton = helpers / 'proton-run'
            proton.write_text(f'#!{sys.executable}\nimport os\nfrom pathlib import Path\n'
                'Path(os.environ["PROTON_LOG_DIR"], "steam-480.log").write_text('
                '"\\n".join("wine-debug-" + str(i) for i in range(140)))\n'
                'os.write(1, b"verbose-output" * 1500000)\n'
                'print("PORTWYN_GAME_RECOVERY:closed game loader-lock owner 015c")\n'
                'raise SystemExit(124)\n')
            proton.chmod(0o755)
            terminal = helpers / 'xterm'
            terminal.write_text(f'#!{sys.executable}\nimport os, subprocess, sys\nfrom pathlib import Path\n'
                'command = sys.argv[sys.argv.index("-e") + 1:]\n'
                'result = subprocess.run(command, input="\\n", text=True, capture_output=True)\n'
                'Path(os.environ["TEST_TRANSCRIPT"]).write_text(result.stdout)\n'
                'raise SystemExit(result.returncode)\n')
            terminal.chmod(0o755)
            transcript = root / 'transcript'
            env = dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(root / 'data'),
                       XDG_CACHE_HOME=str(root / 'cache'), PORTWYN_GAME_LOG_DIR=str(root / 'logs'),
                       PROTON_LOG_DIR=str(root / 'proton-logs'), PROTON_LOG='-fex', SteamAppId='480',
                       DISPLAY=':99', PATH=str(helpers) + os.pathsep + os.environ['PATH'],
                       TEST_TRANSCRIPT=str(transcript))
            source = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-open-exe'
            fixture = root / 'portwyn-open-exe'
            fixture.write_text(source.read_text().replace('/usr/local/bin/portwyn-run-logged',
                                                         str(source.with_name('portwyn-run-logged'))))
            result = subprocess.run(['sh', str(fixture), str(target)], env=env,
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 124)
            self.assertFalse(transcript.exists(), 'a guest terminal was opened')
            self.assertLessEqual((root / 'logs/unrelated-game.log').stat().st_size, 16 * 1024 * 1024)

    def test_minimal_game_logs_still_lead_to_the_component_offer(self):
        source = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-open-exe'
        for fresh in (True, False):
            with self.subTest(fresh=fresh), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'Game.exe').touch()
                logs, helpers = root / 'proton-logs', root / 'bin'
                logs.mkdir()
                helpers.mkdir()
                (logs / 'exe-1.log').write_text('from an earlier run')
                os.utime(logs / 'exe-1.log', (1, 1))
                for name, body in {
                        'portwyn-title-key': 'print("exe-1")', 'portwyn-steam-prefix': '',
                        'portwyn-deps': 'import os, sys\nopen(os.environ["OFFERED"], "a").write(" ".join(sys.argv[2:]))',
                        'proton-run': 'import os\n' + ('open(os.environ["PROTON_LOG_DIR"] + "/exe-1.log", "w").write("x")\n'
                                                       if fresh else '') + 'raise SystemExit(3)',
                        'md5sum': 'print("0" * 32)'}.items():
                    (helpers / name).write_text(f'#!{sys.executable}\n{body}\n')
                    (helpers / name).chmod(0o755)
                fixture = root / 'open-exe'
                fixture.write_text(source.read_text()
                                   .replace('/usr/local/bin/portwyn-run-logged', str(source.with_name('portwyn-run-logged')))
                                   .replace('/usr/local/bin/', str(helpers) + '/'))
                offered = root / 'offered'
                offered.touch()
                env = dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(root / 'data'), OFFERED=str(offered),
                           XDG_CACHE_HOME=str(root / 'cache'), PROTON_LOG_DIR=str(logs),
                           PATH=str(helpers) + os.pathsep + os.environ['PATH'])
                env.pop('PROTON_LOG', None)
                result = subprocess.run(['sh', str(fixture), str(root / 'Game.exe')], env=env,
                                        capture_output=True, text=True, timeout=20)
                self.assertEqual(result.returncode, 3, result.stderr)
                self.assertEqual(offered.read_text(), f"--offer --program {root / 'Game.exe'} --log {logs / 'exe-1.log'} "
                                 '--title exe-1' if fresh else '')

    def test_the_game_starts_again_once_only_after_a_component_was_installed(self):
        source = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-open-exe'
        for answer, again, launches in ((10, 0, ['unset', '1']), (10, 7, ['unset', '1']), (0, 0, ['unset']), (1, 0, ['unset'])):
            with self.subTest(answer=answer, again=again), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'Game.exe').touch()
                logs, helpers = root / 'proton-logs', root / 'bin'
                logs.mkdir()
                helpers.mkdir()
                for name, body in {
                        'portwyn-title-key': 'print("exe-1")', 'portwyn-steam-prefix': '',
                        'portwyn-deps': f'raise SystemExit({answer})',
                        'proton-run': 'import os\nfrom pathlib import Path\n'
                                      'again = os.environ.get("PORTWYN_DEPS_RELAUNCH", "unset")\n'
                                      'open(os.environ["LAUNCHES"], "a").write(again + "\\n")\n'
                                      'Path(os.environ["PROTON_LOG_DIR"], "exe-1.log").write_text(again)\n'
                                      f'raise SystemExit(3 if again == "unset" else {again})',
                        'md5sum': 'print("0" * 32)'}.items():
                    (helpers / name).write_text(f'#!{sys.executable}\n{body}\n')
                    (helpers / name).chmod(0o755)
                fixture = root / 'open-exe'
                fixture.write_text(source.read_text()
                                   .replace('/usr/local/bin/portwyn-run-logged', str(source.with_name('portwyn-run-logged')))
                                   .replace('/usr/local/bin/', str(helpers) + '/'))
                env = dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(root / 'data'), LAUNCHES=str(root / 'launches'),
                           XDG_CACHE_HOME=str(root / 'cache'), PROTON_LOG_DIR=str(logs),
                           PATH=str(helpers) + os.pathsep + os.environ['PATH'])
                for name in ('PROTON_LOG', 'PORTWYN_DEPS_RELAUNCH'):
                    env.pop(name, None)
                result = subprocess.run(['sh', str(fixture), str(root / 'Game.exe')], env=env,
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual((root / 'launches').read_text().split(), launches)
                self.assertEqual(result.returncode, again if len(launches) == 2 else 3, result.stderr)
                if len(launches) == 2:
                    self.assertEqual((logs / 'exe-1.log.before-dependencies').read_text(), 'unset')



if __name__ == '__main__':
    unittest.main()
