"""PID 1 must survive errors and a poweroff applet that returns."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import unittest

INIT = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-runtime-init'


class InitFailureTests(unittest.TestCase):
    def test_desktop_has_no_serial_output_descriptor(self):
        source = INIT.read_text()
        self.assertLess(source.index('chown 0:0 /dev/ttyAMA0 /dev/console'),
                        source.index('chmod 0600 /dev/ttyAMA0 /dev/console'))
        self.assertLess(source.index('chmod 0600 /dev/ttyAMA0 /dev/console'),
                        source.index('exec > /dev/ttyAMA0 2>&1'))
        self.assertNotIn('chown 0:1000 /dev/ttyAMA0', source)
        self.assertIn('setsid "$@" </dev/null >"$desktop_output" 2>&1', source)
        service = INIT.with_name('portwyn-agent-service').read_text()
        self.assertIn('chmod 0600 /dev/hvc1 || exit 1', service)
        self.assertIn('portwyn-agent <&3 >&3 3>&-', service)

    def test_guard_is_installed_before_the_first_fallible_mount(self):
        source = INIT.read_text()
        self.assertIn("trap 'runtime_init_exit $?' EXIT", source)
        self.assertLess(source.index("trap 'runtime_init_exit"), source.index('mount -o remount,rw,noatime /'))

    def test_poweroff_return_cannot_reach_exit_or_skip_readonly(self):
        source = INIT.read_text()
        self.assertIn('runtime_poweroff() {', source)
        helper = source.split('runtime_poweroff() {', 1)[1].split('\n}\n', 1)[0]
        helper = helper.replace('/bin/busybox poweroff -f', 'mock_poweroff')
        script = '''
set -eu
attempt=0
sync() { echo synced; }
mount() { echo remount; return "$remount_status"; }
mock_poweroff() { attempt=$((attempt + 1)); echo poweroff; return 1; }
sleep() { if test "$attempt" -ge 2; then exit 0; fi; }
runtime_poweroff() {
''' + helper + '''
}
runtime_poweroff
echo BUG_RETURNED
'''
        for status, marker in [
            (0, 'PORTWYN_RUNTIME_ROOT_READONLY'),
            (1, 'PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-remount-failed'),
        ]:
            with self.subTest(remount_status=status):
                result = subprocess.run(['sh'], input=f'remount_status={status}\n' + script,
                                        text=True, capture_output=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                lines = result.stdout.splitlines()
                self.assertEqual(lines[:5], [
                    'synced', 'remount', marker, 'PORTWYN_RUNTIME_POWEROFF_REQUESTED', 'poweroff',
                ])
                self.assertNotIn('BUG_RETURNED', lines)
                self.assertEqual(lines.count('poweroff'), 2)
                self.assertIn('PORTWYN_RUNTIME_POWEROFF_RETURNED', lines)

    def test_a_disk_with_errors_is_never_reported_clean(self):
        source = INIT.read_text().split("trap 'runtime_init_exit $?' EXIT", 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'vda').mkdir()
            source = source.replace('/bin/busybox poweroff -f', 'mock_poweroff')
            source = source.replace('/sys/fs/ext4', str(root)).replace('/proc/mounts', str(root / 'mounts'))
            for writable, errors, mounts, clean in [
                ('yes', '0', '/dev/vda / ext4 ro 0 0', True),
                ('yes', None, '/dev/vda / ext4 ro 0 0', True),
                ('yes', '0', None, True),
                ('', '0', '/dev/vda / ext4 ro 0 0', True),
                ('yes', '3', 'proc /proc proc rw 0 0\n/dev/vda / ext4 ro 0 0', False),
                ('no', '0', '/dev/vda / ext4 ro 0 0', False),
            ]:
                with self.subTest(writable=writable, errors=errors, mounts=mounts):
                    for path, text in [(root / 'vda/errors_count', errors), (root / 'mounts', mounts)]:
                        path.unlink(missing_ok=True)
                        if text is not None:
                            path.write_text(text + '\n')
                    result = subprocess.run(['sh'], input=source + f'''
sync() {{ :; }}
mount() {{ :; }}
mock_poweroff() {{ exit 0; }}
root_writable={writable}
runtime_poweroff 0
''', text=True, capture_output=True, timeout=30)
                    lines = result.stdout.splitlines()
                    self.assertEqual(result.stderr, '')
                    self.assertEqual(lines, (
                        ['PORTWYN_RUNTIME_COMPLETE', 'PORTWYN_RUNTIME_ROOT_READONLY'] if clean
                        else ['PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-disk-errors']
                    ) + ['PORTWYN_RUNTIME_POWEROFF_REQUESTED'])

    def test_errexit_uses_guard_and_preserves_exit_status(self):
        source = INIT.read_text().split('# The app boots with root writable', 1)[0]
        source = source.replace('"$$" != 1', '1 != 1')
        source = source.replace('/proc/self/stat', '/nonexistent-init-test-proc-stat')
        script = source + '''
runtime_poweroff() { echo guarded_poweroff; exit 0; }
sh -c 'exit 2'
echo BUG_RETURNED
'''
        result = subprocess.run(['sh'], input=script, text=True, capture_output=True, timeout=30)
        self.assertNotIn('BUG_RETURNED', result.stdout)
        self.assertIn('PORTWYN_RUNTIME_INIT_FAILED:exit=2', result.stdout)
        self.assertIn('guarded_poweroff', result.stdout)

    def test_core_capture_requires_the_boot_opt_in_and_mounted_share(self):
        source = INIT.read_text().split('core_mode=--summary', 1)[1].split(
            'if test "$core_mode" = --capture;', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'PortwynLogs').mkdir()
            for name in ('/proc/cmdline', '/proc/sys/kernel/core_pattern', '/proc/sys/kernel/core_pipe_limit'):
                source = source.replace(name, str(root / Path(name).name))
            source = source.replace('/mnt/mac/Shared', str(root))
            for mounted, cmdline, mode in [
                (True, 'root=/dev/vda', '--summary'),
                (True, 'root=/dev/vda PORTWYN_CRASH_DIAGNOSTICS=1 quiet', '--capture'),
                (True, 'root=/dev/vda PORTWYN_CRASH_DIAGNOSTICS=10', '--summary'),
                (False, 'PORTWYN_CRASH_DIAGNOSTICS=1', '--summary'),
            ]:
                with self.subTest(mounted=mounted, cmdline=cmdline):
                    (root / 'cmdline').write_text(cmdline + '\n')
                    subprocess.run(['sh', '-eu'], input=
                                   f'mountpoint() {{ return {int(not mounted)}; }}\n'
                                   'as_portwyn() { test "$1" = /usr/bin/test || return 1; shift; test "$@"; }\n'
                                   'core_mode=--summary' + source,
                                   text=True, timeout=30, check=True)
                    self.assertEqual((root / 'core_pattern').read_text(),
                                     f'|/usr/local/bin/portwyn-core-dump {mode} %P %u %g %s %t\n')

    def test_windows_crash_mount_ignores_home_and_rejects_existing_target(self):
        helper = INIT.read_text().split('prepare_windows_crash_scratch() {', 1)[1].split('\n}', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            outside = root / 'outside'
            outside.mkdir()
            home = root / 'home'
            home.mkdir()
            (home / '.cache').symlink_to(outside)
            target = root / 'windows-crashes'
            script = f'''
mount() {{ printf '%s\\n' "$*"; }}
prepare_windows_crash_scratch() {{{helper.replace('/run/portwyn/windows-crashes', str(target))}
}}
prepare_windows_crash_scratch
'''
            result = subprocess.run(['sh', '-eu'], input=script, text=True, capture_output=True,
                                    env={'HOME': str(home), 'PATH': '/usr/bin:/bin'}, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f'nodev,nosymfollow tmpfs {target}', result.stdout)
            self.assertEqual(list(outside.iterdir()), [])
            target.rmdir()
            target.symlink_to(outside)
            result = subprocess.run(['sh', '-eu'], input=script, text=True, capture_output=True,
                                    timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
        diagnostics = INIT.with_name('portwyn-game-diagnostics').read_text()
        self.assertIn("SCRATCH = Path('/run/portwyn/windows-crashes')", diagnostics)

    def test_desktop_home_repair_rejects_a_symlink_and_never_walks_children(self):
        source = INIT.read_text()
        helper = source.split('prepare_desktop_home_ownership() {', 1)[1].split('\n}', 1)[0]
        self.assertNotIn('chown -R 1000:1000 /home/portwyn', source)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            home = root / 'home'
            home.mkdir()
            outside = root / 'outside'
            outside.mkdir(mode=0o755)
            (home / 'portwyn').symlink_to(outside)
            helper = helper.replace("'/home'", repr(str(home))).replace(
                'owner.st_uid != 0', f'owner.st_uid != {home.stat().st_uid}')
            result = subprocess.run(['sh', '-eu'], input=
                                    'prepare_desktop_home_ownership() {' + helper +
                                    '\n}\nprepare_desktop_home_ownership\n',
                                    text=True, capture_output=True, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('portwyn', result.stderr)
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)

    def test_desktop_home_repair_takes_back_home_from_an_unknown_owner(self):
        source = INIT.read_text()
        helper = source.split('prepare_desktop_home_ownership() {', 1)[1].split('\n}', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            home = Path(temporary) / 'home'
            home.mkdir()
            home.chmod(0o777)
            # Simulate an owner with no guest account; the test can't chown to root.
            helper = helper.replace("'/home'", repr(str(home))).replace(
                'pwd.getpwuid(owner.st_uid)', 'raise KeyError').replace(
                'os.fchown(parent, 0, 0)', 'pass')
            script = 'f() {' + helper + '\n}\nf\n'
            subprocess.run(['sh', '-eu'], input=script, text=True, capture_output=True, timeout=30)
            self.assertEqual(home.stat().st_mode & 0o777, 0o755)
            known = helper.replace('raise KeyError', 'pwd.getpwuid(owner.st_uid)')
            home.chmod(0o777)
            result = subprocess.run(['sh', '-eu'], input='f() {' + known + '\n}\nf\n',
                                    text=True, capture_output=True, timeout=30)
            self.assertIn('unsafe /home', result.stderr)
            self.assertEqual(home.stat().st_mode & 0o777, 0o777)

    def test_xorg_and_its_clients_use_the_session_cookie(self):
        source = INIT.read_text()
        self.assertNotIn(' -ac ', source)
        self.assertEqual(source.count('-auth "$XAUTHORITY"'), 5)
        self.assertIn('as_portwyn timeout -k 1 1 xdpyinfo', source)
        self.assertIn('as_portwyn env XAUTHORITY=/dev/null timeout -k 1 1 xdpyinfo', source)
        agent = (INIT.parents[2] / 'crates/portwyn-agent/src/main.rs').read_text()
        self.assertIn('"xclip"', agent)
        self.assertIn('.env("DISPLAY", ":99")', agent)
        self.assertIn('.env("XAUTHORITY", "/run/portwyn/x11.auth")', agent)
        helper = source.split('prepare_x11_authority() {', 1)[1].split('\n}', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            auth = Path(temporary) / 'x11.auth'
            helper = helper.replace('/run/portwyn/x11.auth', str(auth)).replace(
                'os.fchown(fd, -1, 1000)', f'os.fchown(fd, -1, {os.getgid()})')
            script = 'prepare_x11_authority() {' + helper + '\n}\nprepare_x11_authority\n'
            subprocess.run(['sh', '-eu'], input=script, text=True, check=True, timeout=30)
            data = auth.read_bytes()
            self.assertEqual(struct.unpack_from('!H', data)[0], 256)
            offset = 2
            fields = []
            for _ in range(4):
                length = struct.unpack_from('!H', data, offset)[0]
                offset += 2
                fields.append(data[offset:offset + length])
                offset += length
            self.assertEqual(fields[:3], [os.fsencode(socket.gethostname()), b'99', b'MIT-MAGIC-COOKIE-1'])
            self.assertEqual(len(fields[3]), 16)
            self.assertEqual(offset, len(data))
            self.assertEqual(auth.stat().st_mode & 0o777, 0o640)

    def test_x11_autostart_logs_are_opened_inside_the_user_shell(self):
        source = INIT.read_text()
        for log in ('steam-launch.log', 'browser.log'):
            with self.subTest(log=log):
                before, after = source.split(f'exec > "$HOME/.cache"/portwyn/{log} 2>&1', 1)
                command = before.rsplit('/usr/bin/su -s /bin/sh "$desktop_user" -c \'', 1)[-1]
                self.assertTrue(command.lstrip().startswith('export DISPLAY=:99'))
                self.assertEqual(after.split("' </dev/null", 1)[1].splitlines()[0], ' &')

    def test_browser_probe_requires_pid_namespace_and_seccomp(self):
        browser = INIT.with_name('portwyn-browser').read_text()
        self.assertIn('PORTWYN_RUNTIME_WARNING:chromium-sandbox-unverified', INIT.read_text())
        with tempfile.TemporaryDirectory() as temporary:
            stubs = '''
id() { echo 1000; }
timeout() {
    case " $* " in *--headless*--allow-chrome-scheme-url*chrome://sandbox*) ;;
        *) exit 9 ;;
    esac
    test "$BROWSER_EXIT" = 0 || return 7
    printf '<tr><td class="good">PID namespaces</td><td>%s</td></tr>\\n' "$PID_NS"
    printf '<tr><td>Seccomp-BPF sandbox</td><td class="good">%s</td></tr>\\n' "$SECCOMP"
}
'''
            for pid, seccomp, launch, expected in [
                ('Yes', 'Yes', '0', 0), ('No', 'Yes', '0', 1), ('Yes', 'No', '0', 1),
                ('Yes', 'Yes', '1', 1),
            ]:
                with self.subTest(pid=pid, seccomp=seccomp, launch=launch):
                    result = subprocess.run(
                        ['sh', '-s', '--', '--check-sandbox'], input=stubs + browser, text=True,
                        env=dict(PATH='/usr/bin:/bin', XDG_RUNTIME_DIR=temporary,
                                 PID_NS=pid, SECCOMP=seccomp, BROWSER_EXIT=launch), timeout=30)
                    self.assertEqual(result.returncode, expected)
                    self.assertEqual(list(Path(temporary).iterdir()), [])
            # Checked once for these versions; a failure is checked again.
            home = Path(temporary) / 'home'
            home.mkdir()
            versions = 'uname() { echo "$KERNEL"; }\ncat() { case "$1" in *.lock) echo 156 ;; *) command cat "$@" ;; esac; }\n'
            for kernel, seccomp, expected in (
                    ('a', 'No', 1), ('a', 'Yes', 0), ('a', 'No', 0), ('b', 'No', 1), ('b', 'Yes', 0)):
                with self.subTest(kernel=kernel, seccomp=seccomp):
                    result = subprocess.run(
                        ['sh', '-s', '--', '--check-sandbox'], input=versions + stubs + browser, text=True,
                        env=dict(PATH='/usr/bin:/bin', XDG_RUNTIME_DIR=temporary, HOME=str(home), KERNEL=kernel,
                                 PID_NS='Yes', SECCOMP=seccomp, BROWSER_EXIT='0'), timeout=30)
                    self.assertEqual(result.returncode, expected)

    def test_standalone_workloads_drop_privileges_and_reject_linked_prefixes(self):
        source = INIT.read_text()
        self.assertIn("' portwyn-dxmt-prefix \"$workload_abi\"", source)
        helper = source[source.index('proton_exec() {'):source.index('configure_graphics_cache() {')]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            prefix = root / 'prefix'
            outside = root / 'outside'
            outside.mkdir()
            prefix.symlink_to(outside)
            setpriv = root / 'setpriv'
            setpriv.write_text('#!/bin/sh\nprintf "%s:%s\\n" "$HOME" "$*"\n')
            setpriv.chmod(0o755)
            helper = helper.replace('/usr/bin/setpriv', str(setpriv))
            script = helper + '''
! prepare_standalone_prefix || exit 9
proton_command workload-path app.exe
'''
            result = subprocess.run(['sh', '-eu'], input=script, text=True, capture_output=True,
                                    env=dict(PATH='/usr/bin:/bin', standalone_game='1',
                                             STEAM_COMPAT_DATA_PATH=str(prefix)), timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '/home/portwyn:--reuid=1000 --regid=1000 '
                             '--init-groups --no-new-privs -- workload-path app.exe\n')
            self.assertEqual(list(outside.iterdir()), [])


if __name__ == '__main__':
    unittest.main()
