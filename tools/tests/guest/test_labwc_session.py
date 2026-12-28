"""The whole desktop session script around a stub compositor."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
import subprocess
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-labwc-session'


class LabwcSession(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.log = self.root / 'cache/portwyn/log/labwc.log'
        self.shutdown = self.root / 'portwyn-desktop.shutdown'

    def stub(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def run_session(self, cmdline='', runs=1, first=''):
        """Each compositor run but the last exits with an error. Return what every run was given."""
        root = self.root
        compositor = (f'echo "${{0#{root}/}} $*" >> {root}/runs\n'
                      f'if test $(grep -c . {root}/runs) -ge {runs}; then touch {self.shutdown}; exit 0; fi\n{first}\nexit 1')
        self.stub(root / 'bin/labwc', compositor)
        self.stub(root / 'capture/bin/labwc', compositor)
        self.stub(root / 'bin/sleep', 'test "$1" = 1 || exit 0\nexec /bin/sleep 1')
        self.stub(root / 'bin/timeout', 'exit 1')
        (root / 'cmdline').write_text(cmdline + '\n')
        (root / 'profile').write_text('')
        (root / 'audio').write_text('audio_session_pid=\nstop_audio_session() { :; }\n')
        source = SOURCE.read_text()
        for old, new in (('/usr/local/bin:', f'{root}/bin:'), ('/proc/cmdline', f'{root}/cmdline'),
                         ('/usr/local/lib/portwyn/graphics-profile-env', f'{root}/profile'),
                         ('/usr/local/lib/portwyn/audio-session', f'{root}/audio'),
                         ('/opt/portwyn/labwc-capture-unqualified', f'{root}/capture'),
                         ('/run/portwyn/control.shutdown', f'{root}/control')):
            self.assertIn(old, source)
            source = source.replace(old, new)
        result = subprocess.run(['/bin/dash'], input=source, text=True, capture_output=True, timeout=30,
                                env=dict(HOME=str(root), XDG_RUNTIME_DIR=str(root), XDG_CACHE_HOME=str(root / 'cache'),
                                         DBUS_SESSION_BUS_ADDRESS='unix:path=/none', PATH=os.defpath))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('PORTWYN_DESKTOP_SHUTDOWN_REQUESTED', result.stdout)
        return (root / 'runs').read_text().splitlines()

    def test_the_boot_choices_pick_the_compositor_and_its_log_level(self):
        for cmdline, expected in (('', 'capture/bin/labwc -C /etc/xdg/labwc'),
                                  ('portwyn.labwc_debug=1', 'capture/bin/labwc -d -C /etc/xdg/labwc'),
                                  ('portwyn.stock_labwc=1', 'bin/labwc -C /etc/xdg/labwc')):
            with self.subTest(cmdline=cmdline):
                (self.root / 'runs').write_text('')
                self.assertEqual(self.run_session(cmdline), [expected])

    def test_the_log_of_the_session_before_is_kept(self):
        self.log.parent.mkdir(parents=True)
        self.log.write_text('before\n')
        self.run_session()
        self.assertEqual(self.log.with_name('labwc.log.previous').read_text(), 'before\n')
        self.assertNotIn('before', self.log.read_text())

    def test_an_old_shutdown_mark_does_not_end_a_new_session(self):
        self.shutdown.touch()
        self.assertEqual(len(self.run_session(runs=2)), 2)

    def test_steam_comes_back_after_a_compositor_crash_only_if_it_ran(self):
        mark = self.root / 'portwyn-desktop.restore-steam'
        self.run_session(runs=2)
        self.assertFalse(mark.exists())
        (self.root / 'runs').unlink()
        self.run_session(runs=2, first=f'touch {self.root}/portwyn-desktop.steam-running')
        self.assertTrue(mark.exists())


if __name__ == '__main__':
    unittest.main()
