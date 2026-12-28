"""Run production teardown with a zombie leader whose worker still owns files."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import subprocess
import tempfile
import unittest

INIT = Path(__file__).resolve().parents[3] / "guest/runtime/portwyn-runtime-init"


class DesktopThreadShutdownTests(unittest.TestCase):
    def test_readonly_transition_waits_for_delayed_kernel_writers(self):
        source = INIT.read_text().split("remount_runtime_readonly() {", 1)[1].split(
            "\n}\n", 1)[0] + "\n}\n"
        script = '''
attempt=0
synced=0
sync() { synced=1; }
sleep() { :; }
ps() { :; }
mount() { test "$synced" = 1 || exit 9; attempt=$((attempt + 1)); test "$attempt" -ge 3; }
remount_runtime_readonly() {
''' + source + '''
remount_runtime_readonly
test "$attempt" = 3
'''
        result = subprocess.run(["sh", "-eu"], input=script, text=True,
                                capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PORTWYN_RUNTIME_ROOT_WAITING", result.stdout)

    def test_steam_is_asked_to_quit_once_before_any_program_is_stopped(self):
        source = INIT.read_text().split("stop_desktop_account() {", 1)[1].split("\n}\n", 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            observer = root / 'portwyn-steam-observer'
            observer.write_text(f'#!/bin/sh\necho "steam $*" >> {root}/order\nexit 1\n')
            observer.chmod(0o755)
            self.assertIn('/usr/local/bin/portwyn-steam-observer', source)
            source = source.replace('/usr/local/bin/portwyn-steam-observer', str(observer)).replace(
                '/run/portwyn/control.shutdown', str(root / 'control.shutdown'))
            script = f'''
desktop_user=portwyn
desktop_session_pid=123
kill() {{ echo "session $1" >> {root}/order; }}
pkill() {{ echo "account $1" >> {root}/order; }}
sleep() {{ :; }}
ps() {{ echo Z; }}
timeout() {{ shift 2; "$@"; }}
stop_desktop_account() {{''' + source + '''
}
stop_desktop_account
stop_desktop_account
'''
            result = subprocess.run(["sh", "-eu"], input=script, text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((root / 'order').read_text().splitlines(), [
                'steam --shutdown-session portwyn', 'session 123', 'account -TERM', 'session 123', 'account -TERM'])
            # Steam that doesn't answer is reported and doesn't stop the shutdown.
            self.assertIn('PORTWYN_DESKTOP_STOP_STEAM_UNCLEAN', result.stdout)
            self.assertTrue((root / 'control.shutdown').exists())

    def test_zombie_leader_does_not_hide_a_live_worker(self):
        source = INIT.read_text().split("stop_desktop_account() {", 1)[1].split(
            "\nprepare_internet()", 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = source.replace('/run/portwyn/control.shutdown', str(root / 'control.shutdown'))
            script = f'''
desktop_user=portwyn
desktop_session_pid=123
XDG_RUNTIME_DIR={root}
kill() {{ :; }}
pkill() {{ case "$*" in *KILL*) touch {root}/killed ;; esac; }}
sleep() {{ :; }}
ps() {{
    if test ! -f {root}/killed; then echo S; return; fi
    case "$*" in
        *-L*)
            if test ! -f {root}/worker-exited; then
                echo Z; echo D
                touch {root}/worker-exited
            else echo Z; fi ;;
        *) echo Zl ;;
    esac
}}
stop_desktop_account() {{
''' + source + f'''
stop_desktop_account
test -f {root}/worker-exited
'''
            result = subprocess.run(["sh", "-eu"], input=script, text=True,
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
