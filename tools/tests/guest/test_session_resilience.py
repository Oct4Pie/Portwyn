"""Run production desktop recovery loops with owned process/time stubs."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SESSION = (ROOT / 'guest/runtime/portwyn-labwc-session').read_text()
INIT = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()


class DesktopRecoveryTests(unittest.TestCase):
    def test_desktop_child_state_distinguishes_sleeping_zombie_and_missing(self):
        source = INIT.split('desktop_child_is_running() {', 1)[1].split('\n}', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for pid, state in ((123, 'S'), (124, 'Z'), (125, 'X')):
                proc = root / str(pid)
                proc.mkdir()
                (proc / 'stat').write_text(f'{pid} (child) Z name) {state} 1 2\n')
            source = source.replace('/proc/', f'{root}/')
            result = subprocess.run(
                ['/bin/sh', '-eu'],
                input='desktop_child_is_running() {' + source + '\n}\n' +
                'for pid in 123 124 125 126; do\n'
                '    if desktop_child_is_running "$pid"; then echo "$pid"; fi\ndone\n',
                text=True, capture_output=True, timeout=30,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '123\n')
            self.assertEqual(result.stderr, '')

    def test_running_session_does_not_trip_pid1_boot_errexit_on_child_failure(self):
        source = INIT.split('    echo PORTWYN_LINUX_SHELL_READY\n', 1)[1].split(
            '    echo "Interactive Linux userspace', 1)[0]
        for diagnostic, expected in ((False, 0), (True, 1)):
            result = subprocess.run(['/bin/sh', '-e'], input=
                                    ('grep() { return 0; }\n' if diagnostic else 'grep() { return 1; }\n') +
                                    source + '\nfalse\necho kept-running\n',
                                    text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, expected, result.stderr)
            self.assertEqual('kept-running' in result.stdout, not diagnostic)

    def test_recovery_reopens_steam_without_a_game_url(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        logged = 'logged() {' + source.split('logged() {', 1)[1].split('\nstart_once() {', 1)[0]
        source = logged + '\nif test -e "$XDG_RUNTIME_DIR/portwyn-desktop.restore-steam";' + source.split(
            'if test -e "$XDG_RUNTIME_DIR/portwyn-desktop.restore-steam";', 1)[1].split(
                '\nif grep -qw portwyn.linux_browser', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'portwyn-desktop.restore-steam').touch()
            steam = root / 'steam'
            steam.write_text('#!/bin/sh\nprintf "arguments:%s\\n" "$#"\n')
            steam.chmod(0o755)
            source = source.replace('/usr/local/bin/portwyn-steam ', str(steam) + ' ')
            result = subprocess.run(['/bin/sh'], input=f'log_dir="{root}"\n' + source + '\nwait\n',
                                    env=dict(os.environ, XDG_RUNTIME_DIR=temporary),
                                    text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((root / 'portwyn-desktop.restore-steam').exists())
            self.assertEqual((root / 'steam-autostart.log').read_text(), 'arguments:0\n')

    def test_a_new_desktop_leaves_steam_closed_after_the_player_quit_it(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        logged = 'logged() {' + source.split('logged() {', 1)[1].split('\nstart_once() {', 1)[0]
        source = logged + '\nif test -e "$XDG_RUNTIME_DIR/portwyn-desktop.restore-steam";' + source.split(
            'if test -e "$XDG_RUNTIME_DIR/portwyn-desktop.restore-steam";', 1)[1].split(
                '\nif grep -qw portwyn.linux_browser', 1)[0]
        for seen in (False, True):
            with self.subTest(seen=seen), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                autostart = root / 'autostart'
                autostart.write_text('#!/bin/sh\necho started\n')
                autostart.chmod(0o755)
                if seen:
                    (root / 'portwyn-desktop.steam-seen').touch()
                script = source.replace('/usr/local/bin/portwyn-steam-autostart', str(autostart))
                subprocess.run(['/bin/sh'], input=f'log_dir="{root}"\ngrep() {{ return 0; }}\n{script}\nwait\n',
                               env=dict(os.environ, XDG_RUNTIME_DIR=temporary), text=True, check=True, timeout=30)
                self.assertEqual((root / 'steam-autostart.log').exists(), not seen)

    def run_labwc_loop(self, labwc_body, clock=None):
        """Run the production restart loop with a stub compositor and clock."""
        source = SESSION.split('cd "$HOME"\n', 1)[1]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stub = root / 'labwc'
            stub.write_text('#!/bin/sh\nn=$(cat "$XDG_RUNTIME_DIR/count" 2>/dev/null || echo 0)\n'
                            'n=$((n + 1))\necho "$n" > "$XDG_RUNTIME_DIR/count"\n' + labwc_body)
            stub.chmod(0o755)
            source = source.replace('/run/portwyn/control.shutdown', str(root / 'control'))
            source = source.replace('/opt/portwyn/labwc-capture-unqualified', str(root / 'none'))
            # The give-up wait polls every 5 s; backoff delays are even.
            stubs = f'''
set -eu
log="{root / 'labwc.log'}"
shutdown_request="{root / 'shutdown'}"
labwc_debug=0
steam_was_running="{root / 'steam-running'}"
sleep() {{
    echo "$1" >> "{root / 'delays'}"
    if test "$1" = 5; then touch "{root / 'shutdown'}"; fi
    /bin/sleep 0.001
}}
timeout() {{ return 0; }}
grep() {{ return 1; }}
{clock or ''}
'''
            result = subprocess.run(['/bin/sh'], input=stubs + source,
                                    env=dict(os.environ, XDG_RUNTIME_DIR=temporary,
                                             PATH=temporary + os.pathsep + os.environ['PATH']),
                                    capture_output=True, text=True, timeout=10)
            starts = int((root / 'count').read_text())
            return result, starts, (root / 'portwyn-desktop.restart-limit').is_file()

    def test_labwc_restart_is_bounded_and_keeps_linux_running_until_shutdown(self):
        result, starts, restart_limit = self.run_labwc_loop('exit 134\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(starts, 11)
        self.assertTrue(restart_limit)
        self.assertEqual(result.stderr.count('PORTWYN_DESKTOP_WM_RESTART:'), 10)
        self.assertIn('delay=20', result.stderr)
        self.assertIn('PORTWYN_DESKTOP_FAILED:labwc-restart-limit:attempts=10:status=134',
                      result.stderr)
        self.assertIn('PORTWYN_DESKTOP_SHUTDOWN_REQUESTED', result.stdout)

    def test_labwc_that_ran_a_minute_restarts_without_reaching_the_limit(self):
        # Every compositor lives 60 s on this clock, so each failure is new.
        clock = ('date() { n=$(cat "$XDG_RUNTIME_DIR/clock" 2>/dev/null || echo 0); '
                 'n=$((n + 60)); echo "$n" > "$XDG_RUNTIME_DIR/clock"; echo "$n"; }')
        result, starts, restart_limit = self.run_labwc_loop(
            'if test "$n" -eq 21; then touch "$XDG_RUNTIME_DIR/shutdown"; fi\nexit 7\n', clock)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(starts, 21)
        self.assertFalse(restart_limit)
        self.assertEqual(result.stderr.count('PORTWYN_DESKTOP_WM_RESTART:labwc:attempt=1:'), 20)
        self.assertNotIn('PORTWYN_DESKTOP_FAILED:', result.stderr)
        self.assertIn('PORTWYN_DESKTOP_SHUTDOWN_REQUESTED', result.stdout)

    def test_pid1_restarts_exited_session_and_only_shutdown_stops_account(self):
        source = INIT.split('        desktop_restarting=0\n', 1)[1].split(
            '        wait "$desktop_session_pid" || status=$?', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = source.replace('/run/user/1000/portwyn-desktop.shutdown', str(root / 'desktop.shutdown'))
            source = source.replace('/run/user/1000/portwyn-desktop.ready', str(root / 'ready'))
            stubs = f'''
set -eu
desktop_session_pid=123
desktop_backend=x11
control_shutdown_request="{root / 'control'}"
controlled_shutdown=0
desktop_restarting=0
restarts=0
desktop_child_is_running() {{ return 1; }}
wait() {{ return 7; }}
sleep() {{ :; }}
stop_desktop_account() {{ echo account-stopped; }}
restart_desktop_session() {{
    restarts=$((restarts + 1))
    echo restarted
    if test "$restarts" -eq 5; then touch "$control_shutdown_request"; fi
}}
'''
            result = subprocess.run(['/bin/sh'], input=stubs + source, text=True,
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.count('restarted'), 5)
            self.assertEqual(result.stdout.count('account-stopped'), 1)
            self.assertIn('PORTWYN_CONTROL_SHUTDOWN_REQUESTED', result.stdout)

    def test_desktop_wait_failure_falls_back_and_pid1_handles_shutdown(self):
        loop = INIT.split('        desktop_restarting=0\n', 1)[1].split(
            '        wait "$desktop_session_pid" || status=$?', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'ready').touch()
            loop = loop.replace('/run/user/1000/portwyn-desktop.ready', str(root / 'ready'))
            stubs = f'''
set -eu
desktop_backend=labwc
desktop_session_pid=123
seatd_pid=456
desktop_restarting=0
control_shutdown_request="{root / 'control'}"
wait_helper=mock_wait
calls=0
sleeps=0
ensure_desktop_seat() {{ :; }}
desktop_child_is_running() {{ return 0; }}
stop_desktop_account() {{ echo account-stopped; }}
mock_wait() {{
    echo "$@"
    calls=$((calls + 1))
    test "$calls" = 1
}}
sleep() {{
    echo "sleep $1"
    sleeps=$((sleeps + 1))
    if test "$sleeps" = 2; then touch "$control_shutdown_request"; fi
}}
'''
            result = subprocess.run(['/bin/sh'], input=stubs + loop, text=True,
                                    capture_output=True, timeout=30, check=True)
            self.assertEqual(result.stdout.splitlines(), [
                '--wait-desktop 123 456', '--wait-desktop 123 456', 'sleep 0.2', 'sleep 0.2',
                'PORTWYN_CONTROL_SHUTDOWN_REQUESTED', 'account-stopped',
            ])

    def test_dead_session_bus_stops_compositor_for_a_fresh_bus(self):
        source = SESSION.split('    (\n        trap - EXIT HUP INT TERM\n', 1)[1].split('    ) &', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            marker = Path(temporary) / 'failed'
            stubs = f'''
set -eu
labwc_pid=123
session_uid=1000
bus_failed="{marker}"
steam_was_running="{Path(temporary) / 'steam-running'}"
steam_running() {{ return 1; }}
sleep() {{ :; }}
timeout() {{ return 1; }}
kill() {{ echo "stopped-compositor:$1"; }}
'''
            result = subprocess.run(['/bin/sh'], input=stubs + source, text=True,
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(marker.exists())
            self.assertIn('stopped-compositor:123', result.stdout)

    def test_a_slow_session_bus_does_not_end_the_game(self):
        source = SESSION.split('    (\n        trap - EXIT HUP INT TERM\n', 1)[1].split('    ) &', 1)[0]
        # 124: no answer in two seconds. 1: the bus refused.
        for answers, expected in (('124 124 124 124 124 0 124 124 124 124 124 124 0', None),
                                  ('1 1 1', 3), ('124 137 ' * 6, 12), ('0 1 1 0 1 1 0', None)):
            with self.subTest(answers), tempfile.TemporaryDirectory() as temporary:
                stubs = f'''
set -eu
labwc_pid=123
session_uid=1000
bus_failed="{temporary}/failed"
steam_was_running="{temporary}/steam-running"
ticks=0
checks=0
steam_running() {{ return 1; }}
sleep() {{ ticks=$((ticks + 1)); test "$ticks" -lt 80; }}
timeout() {{ set -- {answers}; test "$checks" -lt $# || return 0
             shift "$checks"; checks=$((checks + 1)); return "$1"; }}
kill() {{ echo "stopped:$checks"; }}
'''
                result = subprocess.run(['/bin/dash'], input=stubs + source, text=True,
                                        capture_output=True, timeout=30)
                self.assertEqual(result.stdout, '' if expected is None else f'stopped:{expected}\n',
                                 result.stderr)

    def test_steam_recovery_marker_changes_only_when_steam_changes_state(self):
        source = SESSION.split('            if steam_running;', 1)[1].split('            bus_tick=', 1)[0]
        start = SESSION.index('is_session_steam() {')
        functions = SESSION[start:SESSION.index('\nwhile :; do', start)]
        with tempfile.TemporaryDirectory() as temporary:
            marker = Path(temporary) / 'steam-running'
            script = f'''
set -eu
session_uid=1000
steam_was_running="{marker}"
XDG_RUNTIME_DIR="{temporary}"
steam_proc=
cd "{temporary}"
{functions.replace('/proc/', './')}
rm() {{ printf '%s\\n' removed; command rm "$@"; }}
check() {{
    if steam_running;{source}
}}
mkdir 1 2 3
echo steam > 1/comm
printf 'Name:\\tsteam\\nUid:\\t1000 1001 1001 1001\\n' > 1/status
echo steam > 2/comm
check
test ! -e "$steam_was_running"
printf 'Name:\\tsteam\\nUid:\\t1001 1000 1000 1000\\n' > 2/status
check
test -e "$steam_was_running"
test "$steam_proc" = ./2
printf '%s\\n' retained > "$steam_was_running"
check
test "$(cat "$steam_was_running")" = retained
cp 2/comm 3/comm
cp 2/status 3/status
printf 'Name:\\tsteamwebhelper\\nUid:\\t1000 1000 1000 1000\\n' > 2/status
check
test "$steam_proc" = ./3
command rm -r 3
check
check
test ! -e "$steam_was_running"
test -e portwyn-desktop.steam-seen
'''
            result = subprocess.run(['/bin/sh'], input=script, capture_output=True,
                                    text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, 'removed\n')

    def test_seat_service_death_is_paced_and_restarted(self):
        source = INIT.split('        ensure_desktop_seat() {', 1)[1].split('\n        }', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            source = source.replace('/var/log/portwyn/seatd.log', str(Path(temporary) / 'seatd.log'))
            stubs = '''
set -eu
seatd_pid=123
desktop_child_is_running() { return 1; }
wait() { return 7; }
sleep() { echo "delay:$1"; }
seatd() { echo seat-started; }
ensure_desktop_seat() {
'''
            result = subprocess.run(['/bin/sh'], input=stubs + source + '\n}\n' +
                                    'ensure_desktop_seat\nwait || true\n', text=True,
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('delay:5', result.stdout)
            self.assertIn('PORTWYN_DESKTOP_RESTARTING:seat-service', result.stdout)
            self.assertIn('seat-started', (Path(temporary) / 'seatd.log').read_text())

    def test_slow_output_and_dead_optional_helpers_do_not_exit_compositor(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text().split('\nready=0\n', 1)[1]
        source = source.split('\nif grep -qw portwyn.linux_shell_test', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            randr = root / 'wlr-randr'
            randr.write_text(f'''#!/bin/sh
n=$(cat "{root / 'attempts'}" 2>/dev/null || echo 0)
n=$((n + 1)); echo "$n" > "{root / 'attempts'}"
test "$n" -ge 75 || exit 1
echo Virtual-1
''')
            randr.chmod(0o755)
            stubs = f'''
set -eu
ready=0
log_dir="{root}"
desktop_pid=1 dimmer_pid=2 top_pid=3 dock_pid=4 display_follow_pid=5
kill() {{ return 1; }}
sleep() {{ :; }}
labwc() {{ echo BUG_EXITED; exit 99; }}
'''
            result = subprocess.run(['/bin/sh'], input=stubs + source,
                                    env=dict(os.environ, XDG_RUNTIME_DIR=temporary,
                                             PATH=temporary + os.pathsep + os.environ['PATH']),
                                    text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / 'portwyn-desktop.ready').exists())
            self.assertEqual(int((root / 'attempts').read_text()), 75)
            self.assertIn('PORTWYN_DESKTOP_DEGRADED:labwc-components', result.stderr)
            self.assertNotIn('BUG_EXITED', result.stdout)


class ServiceRecoveryTests(unittest.TestCase):
    """The control and window services, and a full disk, under the guest's shell rules."""

    def shell(self, root, source, **env):
        # /bin/dash is the guest's sh; macOS ships it too.
        return subprocess.run(['/bin/dash'], input=source, text=True, capture_output=True, timeout=30,
                              env=dict(os.environ, XDG_RUNTIME_DIR=str(root), HOME=str(root),
                                       PATH=f'{root}:' + os.environ['PATH'], **env))

    def stub(self, path, body):
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def agent_service(self, root, agent, cmdline='portwyn.control=1'):
        self.stub(root / 'portwyn-agent', 'echo start >> starts\nn=$(grep -c . starts)\n' + agent)
        for name in ('chown', 'chmod', 'stty', 'timeout'):
            self.stub(root / name, 'exit 0')
        (root / 'cmdline').write_text(f'quiet {cmdline}\n')
        (root / 'uptime').write_text('10.5 1.0\n')
        source = (ROOT / 'guest/runtime/portwyn-agent-service').read_text()
        for old, new in (('/proc/cmdline', 'cmdline'), ('/proc/uptime', 'uptime'),
                         ('/dev/uinput', 'none'), ('/dev/console', 'console'),
                         ('/run/portwyn/control.shutdown', 'shutdown'), ('/dev/hvc1', 'port'),
                         ('/dev/hvc0', 'serial'), ('/usr/local/bin/', f'{root}/')):
            source = source.replace(old, new)
        source = source.replace('>serial', '>>serial')
        return self.shell(root, f'cd {root}\nsleep() {{ echo "$1" >> delays; touch port; }}\n' + source)

    def test_agent_stays_off_unless_the_mac_app_asked_for_it(self):
        for cmdline in ('', 'portwyn.control=0', 'portwyn.control=10', 'x.portwyn.control=1'):
            with self.subTest(cmdline=cmdline), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                result = self.agent_service(root, 'touch shutdown', cmdline)
                self.assertEqual(result.returncode, 0, result.stderr)
                for name in ('starts', 'port', 'console', 'delays'):
                    self.assertFalse((root / name).exists(), name)

    def test_agent_restarts_with_a_new_handshake_until_shutdown(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = self.agent_service(root, 'test "$n" -lt 3 || touch shutdown\nexit 7')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len((root / 'starts').read_text().split()), 3)
            # One bad 12-byte header per restart: the Mac drops the old session.
            self.assertEqual((root / 'port').read_text(), '#' * 24)
            self.assertIn('PORTWYN_CONTROL_RESTARTING:status=7:delay=2', (root / 'serial').read_text())

    def test_agent_that_keeps_failing_stops_with_a_message(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = self.agent_service(root, 'exit 7')
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(len((root / 'starts').read_text().split()), 11)
            self.assertIn('PORTWYN_CONTROL_STOPPED:status=7', (root / 'serial').read_text())

    def test_control_port_that_appears_late_is_opened(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'later').mkdir()
            source = (ROOT / 'guest/runtime/portwyn-agent-service').read_text()
            wait = 'until ' + source.split('until ', 1)[1].split('\nchown', 1)[0]
            wait = wait.replace('/dev/hvc1', 'new/port')
            result = self.shell(root, f'cd {root}\nsleep() {{ mv later new; touch new/port; }}\n'
                                + wait + '\necho opened')
            self.assertEqual((result.returncode, result.stdout), (0, 'opened\n'), result.stderr)

    def window_service(self, root, body, before=''):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        source = source.split('\nfi\n', 1)[1].split('\n# Guest tray icons', 1)[0]
        source = source.replace('/run/portwyn/control.shutdown', str(root / 'shutdown'))
        for name in ('portwyn-shader-cache', 'portwyn-prepared-shaders'):
            self.stub(root / name, 'exit 0')
        self.stub(root / 'portwyn-window-control', f'echo start >> {root}/starts\n'
                  f'n=$(grep -c . {root}/starts)\n' + body)
        source = source.replace('/usr/local/bin/', f'{root}/')
        return self.shell(root, f'set -eu\nlog_dir={root}\nsleep() {{ :; }}\n{before}\n' + source + '\nwait\n')

    def test_window_service_restarts_with_a_limit(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = self.window_service(root, 'echo trace-$n; exit 9')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len((root / 'starts').read_text().split()), 11)
            self.assertIn('window-control:restarting:status=9:delay=30', result.stderr)
            self.assertIn('PORTWYN_DESKTOP_DEGRADED:window-control:stopped:status=9', result.stderr)
            self.assertIn('trace-1\n', (root / 'window-control.log').read_text())

    def test_window_service_of_an_old_compositor_is_not_restarted(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = self.window_service(root, f'echo other > {root}/portwyn-desktop.autostart; exit 9')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((root / 'starts').read_text().split(), ['start'])

    def test_a_new_compositor_replaces_helpers_and_keeps_shader_work(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        source = source.split('\nfi\n', 1)[1].split('\n# GTK reads its theme', 1)[0]
        names = ('portwyn-shader-cache', 'portwyn-prepared-shaders', 'portwyn-window-control',
                 'portwyn-tray', 'portwyn-game-diagnostics', 'portwyn-memory-notices')
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in names:
                self.stub(root / name, f'echo {name} >> {root}/starts')
            # PID, name, start time in the list, start time now.
            for pid, _, _, now in (old := ((11, 'tray', 100, 100), (12, 'window-control', 100, 900),
                                           (13, 'shader-cache', 100, 100), (14, 'shader-jobs', 100, 900),
                                           (15, 'crash-retries', 100, 100), (16, 'steam-icons', 100, None))):
                if now is not None:
                    (root / 'proc' / str(pid)).mkdir(parents=True)
                    (root / 'proc' / str(pid) / 'stat').write_text(
                        f'{pid} (a b) c) S ' + ' '.join(map(str, range(4, 22))) + f' {now} 0 0\n')
            (root / 'portwyn-desktop.helpers').write_text(
                ''.join(f'{name} {pid} {start}\n' for pid, name, start, _ in old))
            # The compositor's session ends at once here, so nothing is started again.
            source = (source.replace('/usr/local/bin/', f'{root}/').replace('/proc/', f'{root}/proc/')
                      .replace('/run/portwyn/control.shutdown', str(root / 'shutdown')))
            (root / 'shutdown').touch()
            result = self.shell(root, f'set -eu\nlog_dir={root}\nkill() {{ echo "$1" >> {root}/killed; }}\n'
                                + source + '\nwait\n')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((root / 'killed').read_text().split(), ['11', '15'])
            self.assertEqual(sorted((root / 'starts').read_text().split()), sorted(names[1:]))
            helpers = [line.split() for line in (root / 'portwyn-desktop.helpers').read_text().splitlines()]
            self.assertIn(['shader-cache', '13', '100'], helpers)
            self.assertEqual(sorted(line[0] for line in helpers),
                             ['crash-retries', 'shader-cache', 'shader-jobs', 'tray', 'window-control'])

    def test_tray_and_display_helper_start_again(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        for helper in ('window-control', 'tray', 'wayland-display-follow'):
            with self.subTest(helper):
                self.assertRegex(source, rf'(?m)^keep_running \S+ /usr/local/bin/portwyn-{helper} &$')

    def test_services_run_once_without_logs_and_keep_their_pid(self):
        source = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        logged = 'logged() {' + source.split('logged() {', 1)[1].split('\nstart_once() {', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.stub(root / 'service', 'echo "$$" >> "$1"\necho message\nexit 17')
            for mode in ('append', 'write'):
                for available in (True, False):
                    with self.subTest(mode=mode, log_open=available):
                        runs = root / f'{mode}-{available}'
                        destination = root if available else root / 'missing'
                        result = self.shell(root, f'log_dir="{destination}"\n{logged}\n'
                                            f'logged service.log {mode} "{root}/service" "{runs}" &\n'
                                            'pid=$!; wait "$pid" && code=0 || code=$?\n'
                                            'printf "%s %s" "$pid" "$code"')
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout, f'{runs.read_text().strip()} 17')
                        self.assertEqual(len(runs.read_text().splitlines()), 1)
                        if available:
                            self.assertIn('message', (root / 'service.log').read_text())

    def test_full_disk_does_not_stop_the_desktop(self):
        # A missing folder fails each write as a full disk does.
        autostart = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        settings = autostart.split('desktop_settings="', 1)[1].split('\nQT_QPA_PLATFORM', 1)[0]
        ready = autostart.split('# Readiness means', 1)[1].split('\nif grep -qw portwyn.linux_shell_test', 1)[0]
        log = SESSION.split('stop_audio_session\n}\n', 1)[1].split('shutdown_request=', 1)[0].split('log="', 1)[1]
        scanout = SESSION.split("printf 'PORTWYN_DESKTOP_DIRECT_SCANOUT", 1)[1].split('\nexport', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            config = root / 'config/pcmanfm-qt/portwyn'
            config.mkdir(parents=True)
            (config / 'settings.conf').write_text('QuickExec=false\n')
            self.stub(root / 'wlr-randr', 'echo Virtual-1')
            self.stub(root / 'cut', 'echo 1')
            for name, source in (
                    ('settings', 'sed() { return 4; }\ndesktop_settings="' + settings),
                    ('markers', 'sed() { case "$1" in -i) return 4 ;; esac; cat "$2"; }\n'
                                'desktop_settings="' + settings.replace('.portwyn-quick-exec', 'no/marker')
                                .replace('.portwyn-default-file-manager', 'no/marker')),
                    ('log', 'log="' + log + "direct_scanout=0 WLR_SCENE_DISABLE_DIRECT_SCANOUT=1\n"
                            "printf 'PORTWYN_DESKTOP_DIRECT_SCANOUT" + scanout),
                    ('ready', 'log_dir=$HOME/no/folder\n#' + ready)):
                with self.subTest(part=name):
                    result = self.shell(root, 'set -eu\n' + source + '\necho kept-running\n',
                                        XDG_CONFIG_HOME=str(root / 'config'),
                                        XDG_CACHE_HOME=str(root / 'no/cache'))
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('kept-running', result.stdout)
            self.assertTrue((root / 'portwyn-desktop.ready').exists())


if __name__ == '__main__':
    unittest.main()
