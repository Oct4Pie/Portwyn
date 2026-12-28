"""Run the real Steam wrapper/observer on host-only disposable client stubs.

Architecture and process-query tools are fixture adapters. No Steam binary,
account, VM, network, or system directory is touched.
"""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import fcntl
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time
import unittest

RUNTIME = Path(__file__).resolve().parents[3] / 'guest/runtime'


class SteamLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='portwyn-steam-lifecycle-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.helpers = self.root / 'bin'
        self.helpers.mkdir()
        self.home = self.root / 'home'
        self.home.mkdir()
        self.proc = self.root / 'proc'
        self.proc.mkdir()
        self.record = self.root / 'client-starts'
        self.steam = self.home / '.local/share/Steam'
        self.client = self.steam / 'steamrtarm64/steam'
        self.client.parent.mkdir(parents=True)
        wrapper = self.steam / 'linuxarm64/steam-launch-wrapper'
        wrapper.parent.mkdir(parents=True)
        self.script(wrapper, 'exit 0')
        for name, body in (
                ('file', "echo 'ELF 64-bit LSB executable, ARM aarch64'"),
                ('pgrep', 'exit 1'), ('pidof', 'exit 1'), ('flock', 'exit 0'), ('sleep', 'exit 0')):
            self.script(self.helpers / name, body)
        self.script(self.helpers / 'python3', 'exec ' + shlex.quote(sys.executable) + ' "$@"')
        (self.helpers / 'readlink').write_text(
            '#!' + sys.executable + '\nimport os,sys\nprint(os.path.realpath(sys.argv[-1]))\n')
        (self.helpers / 'readlink').chmod(0o755)
        for name in ('portwyn-steam', 'portwyn-steam-policy', 'portwyn-steam-observer', 'portwyn-run-logged'):
            source = (RUNTIME / name).read_text()
            source = source.replace('export PATH=/usr/local/bin:/usr/bin:/bin',
                                    'export PATH=' + shlex.quote(str(self.helpers)) + ':/usr/bin:/bin')
            source = source.replace('/usr/local/bin/', str(self.helpers) + '/')
            source = source.replace("Path('/proc')", 'Path(' + repr(str(self.proc)) + ')')
            (self.helpers / name).write_text(source)
        (self.helpers / 'steam-runtime-packages.json').write_text(
            (RUNTIME.parents[1] / 'config/steam-runtime-packages.json').read_text())
        self.env = dict(HOME=str(self.home), PATH=str(self.helpers) + ':/usr/bin:/bin',
                        PORTWYN_STEAM_CEF_GPU='1', FIXTURE_STARTS=str(self.record))

    @staticmethod
    def script(path, body):
        path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
        path.chmod(0o755)

    def launch(self, body):
        self.script(self.client, 'echo started >> "$FIXTURE_STARTS"\n' + body)
        return subprocess.run(['/bin/sh', str(self.helpers / 'portwyn-steam')], env=self.env,
                              cwd=self.root, capture_output=True, text=True, timeout=8)

    def test_normal_menu_style_exit_is_not_restarted(self):
        result = self.launch('exit 0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['started'])
        self.assertIn(':status=0:', result.stderr)
        self.assertNotIn('PORTWYN_STEAM_UPDATE_RESTART:', result.stderr)

    def test_native_failure_is_returned_without_restart(self):
        result = self.launch('exit 17')
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['started'])
        self.assertIn('PORTWYN_STEAM_CLIENT_EXIT:17', result.stderr)
        self.assertNotIn('PORTWYN_STEAM_UPDATE_RESTART:', result.stderr)

    def test_updater_42_restarts_once_and_then_cleanly_exits(self):
        result = self.launch('if test -e "$HOME/updated"; then exit 0; fi\n'
                             'touch "$HOME/updated"\nexit 42')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.record.read_text().splitlines()), 2)
        self.assertEqual(result.stderr.count('PORTWYN_STEAM_UPDATE_RESTART:'), 1)
        self.assertIn(':status=42:', result.stderr)
        self.assertIn(':status=0:', result.stderr)

    def test_repeated_updater_restart_remains_bounded(self):
        result = self.launch('exit 42')
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(len(self.record.read_text().splitlines()), 4)
        self.assertIn('PORTWYN_STEAM_RESTART_LIMIT:', result.stderr)

    def test_restarts_hours_apart_do_not_use_up_the_limit(self):
        clock = shlex.quote(str(self.root / 'clock'))
        self.script(self.helpers / 'date', f'cat {clock} 2>/dev/null || echo 1000')
        # Each run lasts an hour on this clock. Six updates in one session.
        result = self.launch(f'now=$(cat {clock} 2>/dev/null || echo 1000)\n'
                             f'echo $((now + 3600)) > {clock}\n'
                             'test "$(wc -l < "$FIXTURE_STARTS")" -gt 6 && exit 0\nexit 42')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.record.read_text().splitlines()), 7)
        self.assertNotIn('PORTWYN_STEAM_RESTART_LIMIT:', result.stderr)

    def test_damaged_config_does_not_stop_steam(self):
        config = self.steam / 'config/config.vdf'
        config.parent.mkdir()
        config.write_text('"InstallConfigStore" {')
        result = self.launch('exit 0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['started'])
        self.assertIn('PORTWYN_STEAM_POLICY_CONFIG_REPAIRED:source=empty', result.stderr)
        self.assertEqual(config.with_name('config.vdf.damaged').read_text(), '"InstallConfigStore" {')

    def test_unfinished_quit_leaves_a_linux_games_change_pending(self):
        policy = self.helpers / 'portwyn-steam-policy'
        policy.write_text(policy.read_text().replace(
            "/mnt/mac/Shared/PortwynSettings/linux-games.json", str(self.root / 'linux-games.json')))
        (self.root / 'linux-games.json').write_text(
            '{"schema_version": 1, "generation": "' + 'a' * 32 + '", "installed": null, "versions": {}}')
        self.script(self.helpers / 'pidof', 'exit 0')  # The old client never closes.
        observer = self.helpers / 'portwyn-steam-observer'
        observer.write_text('import sys\nif "--quit" in sys.argv: sys.exit(1)\n' + observer.read_text())
        result = self.launch('exit 0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('PORTWYN_STEAM_LINUX_GAMES_PENDING:client-still-running', result.stderr)
        self.assertIn('PORTWYN_STEAM_POLICY_LINUX_GAMES_PENDING:Steam must exit', result.stderr)
        self.assertFalse((self.steam / 'config/portwyn-linux-games-receipt.json').exists())

    def test_quit_request_prevents_a_racing_updater_restart_or_false_error(self):
        for status in (42, 137, 143):
            with self.subTest(status=status):
                result = self.launch('touch .portwyn-quit-request\nexit ' + str(status))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('PORTWYN_STEAM_QUIT_OBSERVED:', result.stderr)
                self.assertNotIn('PORTWYN_STEAM_UPDATE_RESTART:', result.stderr)

    def test_new_launch_clears_previous_quit_intent(self):
        (self.steam / '.portwyn-quit-request').touch()
        result = self.launch('test ! -e .portwyn-quit-request\nexit 17')
        self.assertEqual(result.returncode, 17, result.stderr)

    def test_recording_cannot_silently_join_a_competing_launch(self):
        self.script(self.helpers / 'flock', 'test "$1" != -n')
        self.env['PORTWYN_MSC_CAPTURE_SESSION'] = 'recording-1'
        result = self.launch('exit 0')
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn('PORTWYN_STEAM_RECORDING_REJECTED:', result.stderr)
        self.assertFalse(self.record.exists())

    def test_background_autostart_gives_client_default_interrupt_handling(self):
        # Desktop autostart runs the launcher as a shell background job, and the
        # launcher backgrounds its observer again. Both arrive with SIGINT and
        # SIGQUIT ignored; Steam's foreground steam.sh never does that. The
        # client and everything it starts must see the default dispositions.
        report = ("python3 -c 'import signal\n"
                  "print(*(signal.getsignal(s) is signal.SIG_IGN for s in (signal.SIGINT, signal.SIGQUIT)))'"
                  ' >> "$FIXTURE_STARTS"')
        self.script(self.client, report + '\nexit 0')
        self.env['DISPLAY'] = ':fixture'
        launcher = '/bin/sh ' + shlex.quote(str(self.helpers / 'portwyn-steam'))
        result = subprocess.run(['/bin/sh', '-c', launcher + ' & wait $!'], env=self.env,
                                cwd=self.root, capture_output=True, text=True, timeout=8)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['False False'])

    def test_signal_to_logged_launcher_reaches_client_and_reaps_the_chain(self):
        self.script(self.client, 'echo $$ > "$FIXTURE_STARTS"\nexec /bin/sleep 30')
        self.env['DISPLAY'] = ':fixture'
        # Use the real logger as the desktop does, with only interpreter/path
        # adapters. Signal this fixture's launcher, never any named host process.
        process = subprocess.Popen(['/bin/sh', str(self.helpers / 'portwyn-steam')],
                                   env=self.env, cwd=self.root, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        client_pid = None
        try:
            deadline = time.monotonic() + 5
            while not self.record.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(self.record.exists())
            client_pid = int(self.record.read_text())
            process.terminate()
            _, errors = process.communicate(timeout=8)
            self.assertEqual(process.returncode, 143, errors)
            with self.assertRaises(ProcessLookupError):
                os.kill(client_pid, 0)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
            if client_pid:
                try:
                    os.kill(client_pid, 9)
                except ProcessLookupError:
                    pass


class SteamRequestTests(SteamLifecycleTests):
    """Requests that arrive while another launcher starts or updates Steam."""

    def setUp(self):
        super().setUp()
        (self.helpers / 'flock').write_text(
            '#!' + sys.executable + '\nimport fcntl,sys,time\n'
            'deadline = time.monotonic() + (float(sys.argv[2]) if sys.argv[1] == "-w" else 0)\n'
            'plain = len(sys.argv) == 2\n'
            'if plain or sys.argv[1] == "-u":\n'
            '    fcntl.flock(int(sys.argv[-1]), fcntl.LOCK_EX if plain else fcntl.LOCK_UN); sys.exit()\n'
            'while True:\n'
            '    try: fcntl.flock(int(sys.argv[-1]), fcntl.LOCK_EX | fcntl.LOCK_NB); sys.exit()\n'
            '    except BlockingIOError:\n'
            '        if time.monotonic() >= deadline: sys.exit(1)\n'
            '        time.sleep(0.05)\n')
        self.forwards = self.root / 'forwards'
        self.script(self.helpers / 'python3',
                    f'case "$*" in *--forward*) printf x >> {shlex.quote(str(self.forwards))} ;; esac\n'
                    'exec ' + shlex.quote(sys.executable) + ' "$@"')
        self.log = self.steam / 'logs/console_log.txt'
        self.log.parent.mkdir()
        self.log.write_text('[old] ExecuteSteamURL: "steam://rungameid/7"\n')
        self.script(self.client, 'echo "$*" >> "$FIXTURE_STARTS"\n'
                    'for uri; do echo "[now] ExecuteSteamURL: \\"$uri\\"" >> "$FIXTURE_LOG"; done')
        runtime = self.root / 'run'
        runtime.mkdir()
        self.env.update(FIXTURE_LOG=str(self.log), XDG_RUNTIME_DIR=str(runtime))
        observer = self.helpers / 'portwyn-steam-observer'
        observer.write_text(observer.read_text().replace('limit=300', 'limit=15').replace(
            'receipt=12, settle=2', 'receipt=1, settle=0.3').replace('settle=2', 'settle=0.3').replace(
            'quit_grace=10', 'quit_grace=1'))
        lock = self.home / '.local/share/.portwyn-steam-launch.lock'
        self.owner = lock.open('a')
        self.addCleanup(self.owner.close)
        fcntl.flock(self.owner, fcntl.LOCK_EX)

    def short_limit(self):
        observer = self.helpers / 'portwyn-steam-observer'
        observer.write_text(observer.read_text().replace('limit=15', 'limit=2'))

    def process(self, pid, name, started):
        entry = self.proc / str(pid)
        entry.mkdir()
        (entry / 'comm').write_text(name + '\n')
        (entry / 'exe').symlink_to(self.client.parent.resolve() / name)
        (entry / 'stat').write_text(f'{pid} ({name}) S ' + '1 ' * 18 + f'{started} 0\n')

    def request(self, *arguments):
        child = subprocess.Popen(['/bin/sh', str(self.helpers / 'portwyn-steam'), *arguments], env=self.env,
                                 cwd=self.root, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(lambda: child.poll() is None and child.kill())
        return child

    def finish(self, child):
        _, errors = child.communicate(timeout=20)
        return child.returncode, errors

    def waiting(self, count=1):
        for _ in range(200):
            if self.forwards.exists() and len(self.forwards.read_text()) >= count:
                break
            time.sleep(0.1)
        time.sleep(1)

    def received(self):
        return self.record.read_text().splitlines() if self.record.exists() else []

    def test_requests_wait_for_a_client_that_is_starting(self):
        first, second = self.request('steam://rungameid/7'), self.request('steam://rungameid/8')
        self.waiting(2)
        self.assertIsNone(first.poll())
        self.process(20, 'steam', 100)  # The updater has no web helper yet.
        time.sleep(1)
        self.assertEqual(self.received(), [])
        self.process(21, 'steamwebhelper', 200)
        for child in (first, second):
            status, errors = self.finish(child)
            self.assertEqual(status, 0, errors)
            self.assertIn('PORTWYN_STEAM_FORWARDED:status=0', errors)
        self.assertEqual(sorted(self.received()), ['steam://rungameid/7', 'steam://rungameid/8'])

    def test_helper_of_the_previous_client_is_not_a_ready_client(self):
        self.short_limit()
        self.process(19, 'steamwebhelper', 50)
        self.process(20, 'steam', 100)
        status, errors = self.finish(self.request('steam://rungameid/7'))
        self.assertEqual(status, 1)
        self.assertIn('PORTWYN_STEAM_FORWARD_TIMEOUT:client=missing', errors)
        self.assertEqual(self.received(), [])

    def test_no_client_at_the_limit_fails_without_waiting_for_the_dialog(self):
        self.short_limit()
        shown = self.root / 'shown'
        self.script(self.helpers / 'portwyn-quick-settings',
                    f'echo "$2" > {shlex.quote(str(shown))}\nexec /bin/sleep 30')
        self.env['DISPLAY'] = ':fixture'
        started = time.monotonic()
        status, _ = self.finish(self.request('steam://rungameid/7'))
        self.assertEqual(status, 1)
        self.assertLess(time.monotonic() - started, 15)
        for _ in range(50):
            if shown.exists() and shown.read_text():
                break
            time.sleep(0.1)
        self.assertEqual(shown.read_text(), 'Steam Didn’t Respond\n')

    def test_click_without_a_request_never_waits(self):
        started = time.monotonic()
        status, errors = self.finish(self.request())
        self.assertEqual(status, 0, errors)
        self.assertLess(time.monotonic() - started, 10)
        self.assertEqual(self.received(), [])

    def test_request_starts_steam_when_the_other_launcher_ends(self):
        child = self.request('steam://rungameid/7')
        self.waiting()
        fcntl.flock(self.owner, fcntl.LOCK_UN)
        status, errors = self.finish(child)
        self.assertEqual(status, 0, errors)
        self.assertIn('PORTWYN_STEAM_OBSERVER_STARTED', errors)
        self.assertEqual(self.received(), ['steam://rungameid/7'])

    def test_quit_cancels_a_waiting_request(self):
        child = self.request('steam://rungameid/7')
        self.waiting()
        (self.steam / '.portwyn-quit-request').touch()
        fcntl.flock(self.owner, fcntl.LOCK_UN)
        status, errors = self.finish(child)
        self.assertEqual(status, 0, errors)
        self.assertIn('PORTWYN_STEAM_FORWARD_CANCELLED:quit', errors)
        self.assertEqual(self.received(), [])

    def refuse_first(self):
        self.script(self.client, 'echo "$1" >> "$FIXTURE_STARTS"\n'
                    'echo "[now] ExecuteSteamURL: \\"$1\\"" >> "$FIXTURE_LOG"\n'
                    'if test "$(wc -l < "$FIXTURE_STARTS")" -eq 1; then\n'
                    '    echo "CSteamURLController::ExecuteSteamURL $1 : not allowed yet" >> "$FIXTURE_LOG"\n'
                    '    ${FIXTURE_STAY:-:}\nfi')
        self.process(20, 'steam', 100)
        self.process(21, 'steamwebhelper', 200)

    def test_refused_request_is_sent_again(self):
        self.refuse_first()
        status, errors = self.finish(self.request('steam://rungameid/7'))
        self.assertEqual(status, 0, errors)
        self.assertEqual(self.received(), ['steam://rungameid/7'] * 2)

    def test_refused_first_request_of_a_new_client_is_sent_again(self):
        self.refuse_first()
        self.env['FIXTURE_STAY'] = '/bin/sleep 4'
        fcntl.flock(self.owner, fcntl.LOCK_UN)
        status, errors = self.finish(self.request('steam://rungameid/7'))
        self.assertEqual(status, 0, errors)
        self.assertEqual(self.received(), ['steam://rungameid/7'] * 2)

    def test_repeated_click_shares_one_request(self):
        children = [self.request('steam://rungameid/7') for _ in range(3)]
        self.waiting(3)
        self.process(20, 'steam', 100)
        self.process(21, 'steamwebhelper', 200)
        output = ''
        for child in children:
            status, errors = self.finish(child)
            self.assertEqual(status, 0, errors)
            output += errors
        self.assertEqual(self.received(), ['steam://rungameid/7'], output)

    def test_restart_for_linux_games_waits_for_the_old_launcher(self):
        closed = shlex.quote(str(self.root / 'closed'))
        self.script(self.helpers / 'pidof', f'test ! -e {closed}')
        policy = self.helpers / 'portwyn-steam-policy'
        policy.write_text('import sys\nif sys.argv[1] == "linux-games-pending":\n'
                          f'    open({str(self.root / "closed")!r}, "w")\n')
        self.script(self.helpers / 'pidof', f'test -e {closed} || exit 1\n'
                    f'if test -e {closed}2; then exit 1; fi\ntouch {closed}2')
        child = self.request()
        time.sleep(1)
        fcntl.flock(self.owner, fcntl.LOCK_UN)
        status, errors = self.finish(child)
        self.assertEqual(status, 0, errors)
        self.assertIn('PORTWYN_STEAM_OBSERVER_STARTED', errors)


# Its own cases already ran above, without a competing launcher.
for name in [name for name in vars(SteamLifecycleTests) if name.startswith('test_')]:
    setattr(SteamRequestTests, name, None)


if __name__ == '__main__':
    unittest.main()
