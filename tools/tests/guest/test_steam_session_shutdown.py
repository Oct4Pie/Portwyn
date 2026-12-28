"""CPU tests for normal Steam shutdown before guest account teardown."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import ast
import contextlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import shutil
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]


def gnu_timeout():
    for name in ('gtimeout', 'timeout'):
        executable = shutil.which(name)
        if executable:
            version = subprocess.run([executable, '--version'], capture_output=True, text=True)
            if 'GNU coreutils' in version.stdout:
                return executable
    raise RuntimeError('GNU timeout is required to verify Steam shutdown ordering')


loader = importlib.machinery.SourceFileLoader(
    'steam_shutdown', str(ROOT / 'guest/runtime/portwyn-steam-observer'))
OBSERVER = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(OBSERVER)


class SteamSessionShutdownTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.account = SimpleNamespace(pw_uid=os.getuid(), pw_gid=os.getgid(), pw_dir=str(self.root))
        self.client = self.root / '42'
        self.client.mkdir()
        (self.client / 'comm').write_text('steam\n')
        (self.client / 'stat').write_text('42 (steam) S 1 2 3')
        (self.client / 'environ').write_bytes(
            b'DISPLAY=:7\0WAYLAND_DISPLAY=wayland-9\0DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/7/bus\0'
            b'XDG_CACHE_HOME=/private/cache\0LD_PRELOAD=untrusted.so\0PATH=/bad/path\0SECRET=do-not-copy\0')
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(patch.object(OBSERVER.pwd, 'getpwnam', return_value=self.account))
        self.stack.enter_context(patch.object(OBSERVER.os, 'geteuid', return_value=self.account.pw_uid))
        self.output = io.StringIO()
        self.stack.enter_context(contextlib.redirect_stdout(self.output))

    def test_desktop_ends_after_steam_and_only_after_leaving_a_mark(self):
        """The compositor goes last; its exit counts as a shutdown only with the mark."""
        for session, compositor in (('wayland', 'labwc -e'), ('x11', 'openbox --exit')):
            for steam in (0, 124):
                with self.subTest(session=session, steam=steam), tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    log, mark = root / 'log', root / 'portwyn-desktop.shutdown'
                    note = f'mark=no; test ! -e {mark} || mark=yes; echo "${{0##*/}} $* $mark" >> {log}\n'
                    for name, body in (('id', 'test "$1" = -u && echo 1000 || echo portwyn'),
                                       ('timeout', f'{note}exit {steam}'), ('labwc', note), ('openbox', note)):
                        (root / name).write_text('#!/bin/sh\n' + body + '\n')
                        (root / name).chmod(0o755)
                    result = subprocess.run(
                        ['sh', str(ROOT / 'guest/runtime/portwyn-shutdown')], capture_output=True, text=True,
                        env=dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                                 XDG_RUNTIME_DIR=str(root), XDG_SESSION_TYPE=session))
                    self.assertEqual(result.returncode, 0, result.stderr)
                    asked, ended = log.read_text().splitlines()
                    self.assertTrue(asked.endswith('portwyn-steam-observer --shutdown-session portwyn no'), asked)
                    self.assertEqual(ended, compositor + ' yes')
                    self.assertEqual('STOP_STEAM_UNCLEAN' in result.stderr, steam != 0)

    def test_client_exit_uses_its_session_env_and_never_signals_the_account(self):
        def finish(*args, **kwargs):
            self.assertEqual(args[0], ['/usr/local/bin/portwyn-steam', '--quit', '--graceful'])
            env = kwargs['env']
            self.assertEqual(env['DISPLAY'], ':7')
            self.assertEqual(env['WAYLAND_DISPLAY'], 'wayland-9')
            self.assertEqual(env['DBUS_SESSION_BUS_ADDRESS'], 'unix:path=/run/user/7/bus')
            self.assertEqual(env['PATH'], '/usr/local/bin:/usr/bin:/bin')
            self.assertEqual(env['XDG_CACHE_HOME'], '/private/cache')
            self.assertNotIn('LD_PRELOAD', env)
            self.assertNotIn('SECRET', env)
            self.assertTrue(kwargs['start_new_session'])
            (self.client / 'comm').unlink()
            return Mock(wait=Mock(return_value=0))
        with patch.object(OBSERVER.subprocess, 'Popen', side_effect=finish) as run:
            self.assertEqual(OBSERVER.shutdown_session('portwyn', self.root), 0)
        self.assertEqual(run.call_count, 1)
        self.assertIn('PORTWYN_STEAM_SHUTDOWN_COMPLETE', self.output.getvalue())

    def test_request_timeout_is_bounded_and_reported(self):
        request = Mock(pid=999, wait=Mock(side_effect=[
            subprocess.TimeoutExpired(['quit'], 15),
            subprocess.TimeoutExpired(['quit'], 1)]))
        with patch.object(OBSERVER.subprocess, 'Popen', return_value=request), \
             patch.object(OBSERVER.os, 'killpg') as killpg, \
             patch.object(OBSERVER.time, 'sleep') as sleep:
            self.assertEqual(OBSERVER.shutdown_session('portwyn', self.root), 1)
        killpg.assert_called_once_with(999, OBSERVER.signal.SIGKILL)
        self.assertEqual(request.wait.call_args_list[-1].kwargs, {'timeout': 1})
        sleep.assert_not_called()
        self.assertIn('TIMEOUT:request', self.output.getvalue())

    def test_client_that_ignores_request_uses_same_deadline(self):
        with patch.object(OBSERVER.subprocess, 'Popen', return_value=Mock(wait=Mock(return_value=0))), \
             patch.object(OBSERVER.time, 'monotonic', side_effect=[0, 1, 31]), \
             patch.object(OBSERVER.time, 'sleep') as sleep:
            self.assertEqual(OBSERVER.shutdown_session('portwyn', self.root), 1)
        sleep.assert_not_called()
        self.assertIn('TIMEOUT:client-still-running', self.output.getvalue())

    def test_already_closed_and_zombie_clients_do_not_launch_steam(self):
        (self.client / 'stat').write_text('42 (steam) Z 1 2 3')
        with patch.object(OBSERVER.subprocess, 'Popen') as run:
            self.assertEqual(OBSERVER.shutdown_session('portwyn', self.root), 0)
        run.assert_not_called()

    def test_failed_shutdown_request_is_not_reported_as_clean(self):
        with patch.object(OBSERVER.subprocess, 'Popen', return_value=Mock(wait=Mock(return_value=7))):
            self.assertEqual(OBSERVER.shutdown_session('portwyn', self.root), 1)
        self.assertIn('FAILED:request-status=7', self.output.getvalue())
        self.assertNotIn('SHUTDOWN_COMPLETE', self.output.getvalue())


class TeardownOrderTests(unittest.TestCase):
    def test_outer_timeout_continues_account_teardown_when_observer_never_returns(self):
        source = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()
        function = 'stop_desktop_account() {' + source.split(
            'stop_desktop_account() {', 1)[1].split('\nprepare_internet()', 1)[0]
        function = function.replace('timeout --kill-after', gnu_timeout() + ' --kill-after')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            helper = root / 'steam-stop'
            helper.write_text('#!/bin/sh\ntrap "" TERM\nwhile :; do sleep 1; done\n')
            helper.chmod(0o755)
            function = function.replace('/usr/local/bin/portwyn-steam-observer', str(helper))
            function = function.replace('/run/portwyn/control.shutdown', str(root / 'control.shutdown'))
            function = function.replace('--kill-after=1s 20s', '--kill-after=0.1s 0.1s')
            result = subprocess.run(
                ['/bin/sh', '-eu'], input='''
desktop_user=portwyn
desktop_session_pid=123
kill() { :; }
pkill() { :; }
ps() { :; }
''' + function + '\nstop_desktop_account\n',
                capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('PORTWYN_DESKTOP_STOP_STEAM_UNCLEAN', result.stdout)
            self.assertIn('PORTWYN_DESKTOP_STOP_END', result.stdout)

    def test_account_teardown_follows_normal_request_even_on_timeout(self):
        source = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()
        function = 'stop_desktop_account() {' + source.split(
            'stop_desktop_account() {', 1)[1].split('\nprepare_internet()', 1)[0]
        function = function.replace('timeout --kill-after', gnu_timeout() + ' --kill-after')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            helper = root / 'steam-stop'
            helper.write_text('#!/bin/sh\necho steam-shutdown >> "$EVENTS"\nexit "$QUIT_STATUS"\n')
            helper.chmod(0o755)
            function = function.replace('/usr/local/bin/portwyn-steam-observer', str(helper))
            user_runtime = root / 'user-runtime'
            user_runtime.mkdir()
            protected = root / 'protected'
            protected.write_text('untouched')
            (user_runtime / 'portwyn-desktop.shutdown').symlink_to(protected)
            marker = root / 'control.shutdown'
            function = function.replace('/run/user/1000', str(user_runtime))
            function = function.replace('/run/portwyn/control.shutdown', str(marker))
            for status in ('0', '1'):
                with self.subTest(status=status):
                    events = root / 'events'
                    events.write_text('')
                    stubs = '''
desktop_user=portwyn
desktop_session_pid=123
kill() { echo desktop-term >> "$EVENTS"; }
pkill() { echo account-term >> "$EVENTS"; }
ps() { :; }
sleep() { :; }
'''
                    result = subprocess.run(
                        ['/bin/sh', '-eu'], input=stubs + function +
                        '\nstop_desktop_account\nstop_desktop_account\n',
                        env=dict(os.environ, EVENTS=str(events), QUIT_STATUS=status),
                        capture_output=True, text=True, timeout=30)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    order = events.read_text().splitlines()
                    self.assertEqual(order[:3], ['steam-shutdown', 'desktop-term', 'account-term'])
                    self.assertEqual(order.count('steam-shutdown'), 1)
                    self.assertEqual('PORTWYN_DESKTOP_STOP_STEAM_UNCLEAN' in result.stdout, status == '1')
                    self.assertTrue(marker.is_file())
                    self.assertEqual(protected.read_text(), 'untouched')

    def test_menu_waits_for_steam_before_exiting_compositor(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = root / 'events'
            helper = root / 'steam-stop'
            helper.write_text('#!/bin/sh\necho steam-shutdown >> "$EVENTS"\n')
            helper.chmod(0o755)
            for name in ('labwc', 'openbox'):
                path = root / name
                path.write_text('#!/bin/sh\ntest -f "$XDG_RUNTIME_DIR/portwyn-desktop.shutdown"\n'
                                'echo compositor-exit >> "$EVENTS"\n')
                path.chmod(0o755)
            source = (ROOT / 'guest/runtime/portwyn-shutdown').read_text().replace(
                '/usr/local/bin/portwyn-steam-observer', str(helper))
            source = source.replace('timeout --kill-after', gnu_timeout() + ' --kill-after')
            for session in ('wayland', 'x11'):
                with self.subTest(session=session):
                    events.write_text('')
                    result = subprocess.run(
                        ['/bin/sh'], input='id() { case "$1" in -u) echo 1000 ;; -un) echo portwyn ;; esac; }\n' + source,
                        env=dict(os.environ, EVENTS=str(events), XDG_RUNTIME_DIR=str(root),
                                 XDG_SESSION_TYPE=session, PATH=str(root) + ':/usr/bin:/bin'),
                        capture_output=True, text=True, timeout=30)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(events.read_text().splitlines(), ['steam-shutdown', 'compositor-exit'])

    def test_menu_helper_refuses_to_run_as_root(self):
        source = (ROOT / 'guest/runtime/portwyn-shutdown').read_text()
        result = subprocess.run(['/bin/sh'], input='id() { echo 0; }\n' + source,
                                text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout + result.stderr, '')


class ConfirmationTests(unittest.TestCase):
    def test_only_explicit_accept_restarts_and_cancel_is_default(self):
        source = (ROOT / 'guest/runtime/portwyn-quick-settings').read_text()
        main = next(node for node in ast.parse(source).body
                    if isinstance(node, ast.FunctionDef) and node.name == 'main')
        for response in (1, 0, -4):
            with self.subTest(response=response):
                dialog = Mock()
                dialog.run.return_value = response
                gtk = SimpleNamespace(
                    MessageDialog=Mock(return_value=dialog),
                    MessageType=SimpleNamespace(QUESTION='question'),
                    ButtonsType=SimpleNamespace(NONE='none'),
                    ResponseType=SimpleNamespace(CANCEL=0, OK=1))
                namespace = dict(Gtk=gtk, style_dialog=Mock(), sys=SimpleNamespace(
                    argv=['quick-settings', '--confirm', 'Restart Steam?', 'Capture mode']))
                exec(compile(ast.Module(body=[main], type_ignores=[]), '<main>', 'exec'), namespace)
                with self.assertRaises(SystemExit) as result:
                    namespace['main']()
                self.assertEqual(result.exception.code, 0 if response == 1 else 1)
                dialog.set_default_response.assert_called_once_with(0)
                dialog.destroy.assert_called_once()


if __name__ == '__main__':
    unittest.main()
