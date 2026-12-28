"""Detailed game logs must never stop a Steam game from starting."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import io
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
D = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-game-diagnostics'))
STEAM = (ROOT / 'guest/runtime/portwyn-steam').read_text()
WRAPPER = (ROOT / 'guest/runtime/portwyn-proton-steam').read_text()

SMALL = SimpleNamespace(f_blocks=D['DUMP_BYTES'], f_frsize=1)
LARGE = SimpleNamespace(f_blocks=D['DUMP_BYTES'] + 1, f_frsize=1)


def diagnostic_env(root):
    env = {'PORTWYN_CRASH_DIAGNOSTICS': '1', 'STEAM_COMPAT_DATA_PATH': str(root),
           'PROTON_LOG': '-fex', 'PROTON_LOG_DIR': '/logs'}
    env.update(D['environment'](env))
    return env


class DependencyLogPathTests(unittest.TestCase):
    def test_explicit_log_directory_then_session_home_then_guest_default(self):
        # Exercise the actual adapter's two path expressions without launching
        # Steam/Proton or accessing any host user's state.
        import ast
        tree = ast.parse(WRAPPER)
        # Only the two contiguous statements in the dependency-offer branch,
        # not other log variables used earlier in the adapter.
        statements = next(
            node.body[i:i + 2] for node in ast.walk(tree) if isinstance(node, ast.If)
            for i, child in enumerate(node.body) if isinstance(child, ast.Assign)
            and isinstance(child.targets[0], ast.Name) and child.targets[0].id == 'guest_home')
        self.assertEqual([node.targets[0].id for node in statements], ['guest_home', 'log'])
        expressions = ast.Module(body=statements, type_ignores=[])
        for session, environment, expected in (
            ({'PROTON_LOG_DIR': '/fixture/logs'}, {'HOME': '/fixture/home'}, '/fixture/logs'),
            ({}, {'HOME': '/fixture/home'}, '/fixture/home'),
            ({}, {}, str(Path('/home') / 'portwyn')),
        ):
            scope = dict(Path=Path, proton=SimpleNamespace(g_session=SimpleNamespace(env=session)),
                         os=SimpleNamespace(environ=environment), log_name='game.log')
            exec(compile(expressions, 'dependency-log-path', 'exec'), scope)
            self.assertEqual(scope['log'], Path(expected) / 'game.log')


class SteamContainerShareTests(unittest.TestCase):
    """portwyn-steam adds the scratch to pressure-vessel only when it is mounted."""

    def share(self, mounted):
        block = STEAM[STEAM.index('if mountpoint -q /run/portwyn/windows-crashes'):]
        block = block[:block.index('\nfi\n') + 4]
        with tempfile.TemporaryDirectory() as directory:
            stub = Path(directory) / 'mountpoint'
            stub.write_text(f'#!/bin/sh\nexit {0 if mounted else 1}\n')
            stub.chmod(0o755)
            result = subprocess.run(
                ['/bin/sh', '-ec', block + 'printf %s "$PRESSURE_VESSEL_FILESYSTEMS_RW"'],
                env={'PATH': f'{directory}:/usr/bin:/bin',
                     'PRESSURE_VESSEL_FILESYSTEMS_RW': '/mnt/mac/Shared/PortwynControl'},
                capture_output=True, text=True, check=True)
        return result.stdout

    def test_mounted_scratch_is_shared(self):
        self.assertEqual(self.share(True), '/mnt/mac/Shared/PortwynControl:/run/portwyn/windows-crashes')

    def test_unmounted_scratch_is_not_shared(self):
        self.assertEqual(self.share(False), '/mnt/mac/Shared/PortwynControl')

    def test_share_extends_the_base_list(self):
        self.assertLess(STEAM.index('/mnt/mac/Shared/PortwynControl"'), STEAM.index(':/run/portwyn/windows-crashes"'))

    def test_presets_share_only_the_private_socket_directory_read_only(self):
        init = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()
        self.assertIn('install -d -m 0700 -o 1000 -g 1000 /run/portwyn/display', init)
        self.assertIn('PRESSURE_VESSEL_FILESYSTEMS_RO="$PRESSURE_VESSEL_FILESYSTEMS_RO:/run/portwyn/display"', STEAM)
        self.assertNotIn(':/run/user/1000', STEAM)

    def test_session_owners_are_private_and_writable_in_containers(self):
        init = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()
        self.assertIn('install -d -m 0700 -o 1000 -g 1000 /run/portwyn/session-owners', init)
        self.assertIn('PRESSURE_VESSEL_FILESYSTEMS_RW="$PRESSURE_VESSEL_FILESYSTEMS_RW:/run/portwyn/session-owners"', STEAM)


class CrashSetupFailsOpenTests(unittest.TestCase):
    def assert_safe(self, env, log, reason):
        self.assertEqual(env['PORTWYN_CRASH_DIAGNOSTICS'], '0')
        self.assertIn('winedbg.exe=d', env['WINEDLLOVERRIDES'].split(';'))
        self.assertNotIn('winedbg.exe=b', env['WINEDLLOVERRIDES'])
        # Proton text logs stay on.
        self.assertEqual(env['PROTON_LOG'], '-fex')
        self.assertEqual(env['PROTON_LOG_DIR'], '/logs')
        self.assertIn('PORTWYN_CRASH_DIAGNOSTICS:unavailable:', log.getvalue())
        self.assertIn(reason, log.getvalue())

    def prepare(self, scratch, statvfs=SMALL, mounted=True, run=None, **limits):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env, log, calls = diagnostic_env(root), io.StringIO(), []

            def record(args, **kwargs):
                calls.append((args, kwargs))
                if run:
                    run(args, kwargs)
            prepare = D['prepare_crash_diagnostics']
            with patch('subprocess.run', side_effect=record), \
                 patch('os.path.ismount', return_value=mounted), \
                 patch('os.statvfs', return_value=statvfs), \
                 patch('sys.stderr', io.StringIO()), \
                 patch.dict(prepare.__globals__, {
                     'CRASH_REGISTRY_SECONDS': limits.get('budget', 20),
                     'CRASH_RESTORE_SECONDS': limits.get('restore', 6)}):
                started = time.monotonic()
                enabled = prepare('/wine', env, log, scratch(root))
                elapsed = time.monotonic() - started
            plan = (root / 'portwyn-crash-workdir').is_file()
            records = list(scratch(root).glob('crash-*')) if scratch(root).is_dir() else []
        return SimpleNamespace(enabled=enabled, env=env, log=log, calls=calls,
                               plan=plan, records=records, elapsed=elapsed)

    @staticmethod
    def made(root):
        path = root / 'scratch'
        path.mkdir(exist_ok=True)
        return path

    def test_scratch_shared_into_the_container_enables_records(self):
        result = self.prepare(self.made)
        self.assertTrue(result.enabled)
        self.assertEqual(result.env['PORTWYN_CRASH_DIAGNOSTICS'], '1')
        self.assertIn('winedbg.exe=b', result.env['WINEDLLOVERRIDES'])
        self.assertEqual(len(result.calls), 6)
        self.assertTrue(result.plan)

    def test_scratch_missing_in_the_container_starts_the_game(self):
        # pressure-vessel's /run has no scratch when portwyn-steam didn't share it.
        result = self.prepare(lambda root: root / 'absent', mounted=False)
        self.assertFalse(result.enabled)
        self.assert_safe(result.env, result.log, 'not mounted')
        self.assertFalse(result.calls)

    def test_plain_directory_is_not_a_bounded_scratch(self):
        result = self.prepare(self.made, mounted=False)
        self.assert_safe(result.env, result.log, 'not mounted')
        self.assertFalse(result.records)

    def test_oversized_scratch_starts_the_game(self):
        result = self.prepare(self.made, statvfs=LARGE)
        self.assert_safe(result.env, result.log, 'exceeds the dump bound')
        self.assertFalse(result.calls)

    def test_unwritable_scratch_starts_the_game(self):
        with patch('os.access', return_value=False):
            result = self.prepare(self.made)
        self.assert_safe(result.env, result.log, 'not writable')
        self.assertFalse(result.calls)

    def test_partial_registry_failure_restores_the_stock_debugger(self):
        def fail_third(args, kwargs):
            fail_third.seen.append(args)
            if len(fail_third.seen) == 3:
                raise subprocess.CalledProcessError(1, args)
        fail_third.seen = []
        result = self.prepare(self.made, run=fail_third)
        self.assert_safe(result.env, result.log, 'CalledProcessError')
        self.assertFalse(result.plan)
        self.assertFalse(result.records)
        restores = [args for args, _ in result.calls if D['STOCK_DEBUGGER'] in args]
        self.assertEqual(sorted(args[-1] for args in restores), ['/reg:32', '/reg:64'])
        self.assertTrue(all('Debugger' in args for args in restores))

    def test_registry_writes_share_one_deadline(self):
        def slow(args, kwargs):
            self.assertLessEqual(kwargs['timeout'], 0.2)
            time.sleep(0.05)
        result = self.prepare(self.made, run=slow, budget=0.2, restore=0.1)
        self.assert_safe(result.env, result.log, 'TimeoutExpired')
        # Setup and restore together stay within their two budgets.
        self.assertLess(result.elapsed, 0.6)
        self.assertLess(len(result.calls), 6 + 2)

    def test_off_means_no_work(self):
        env = {'PORTWYN_CRASH_DIAGNOSTICS': '0'}
        with patch('subprocess.run') as run, patch('os.statvfs') as statvfs:
            self.assertFalse(D['prepare_crash_diagnostics']('/wine', env))
            self.assertIsNone(D['start_crash_watch'](env))
        self.assertFalse(run.called or statvfs.called)
        self.assertEqual(env, {'PORTWYN_CRASH_DIAGNOSTICS': '0'})


class CrashWatchFailsOpenTests(unittest.TestCase):
    def test_watcher_start_failure_turns_the_debugger_off(self):
        with tempfile.TemporaryDirectory() as directory:
            env, log = diagnostic_env(Path(directory)), io.StringIO()
            with patch.object(threading.Thread, 'start', side_effect=RuntimeError('no thread')), \
                 patch('sys.stderr', io.StringIO()):
                self.assertIsNone(D['start_crash_watch'](env, log))
        self.assertEqual(env['PORTWYN_CRASH_DIAGNOSTICS'], '0')
        self.assertIn('winedbg.exe=d', env['WINEDLLOVERRIDES'])
        self.assertIn('RuntimeError', log.getvalue())

    def test_collection_failure_keeps_the_exit_status(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'portwyn-crash-workdir').write_text('/elsewhere/crash-1')
            watch = D['CrashWatch'].__new__(D['CrashWatch'])
            watch.env, watch.root, watch.output = {'STEAM_COMPAT_DATA_PATH': str(root)}, root, io.StringIO()
            watch.stop = threading.Event()
            watch.worker = SimpleNamespace(join=lambda **kwargs: None)
            watch.poll = lambda now: set()
            with patch('sys.stderr', io.StringIO()):
                watch.close()
            self.assertIn('PORTWYN_WINDOWS_CRASH_FAILED:ValueError', watch.output.getvalue())


class WrapperTests(unittest.TestCase):
    def test_wrapper_uses_the_fail_open_entry_points(self):
        self.assertIn("diagnostics['prepare_crash_diagnostics']", WRAPPER)
        self.assertIn("diagnostics['start_crash_watch']", WRAPPER)
        self.assertNotIn("diagnostics['configure_prefix']", WRAPPER)
        self.assertNotIn("diagnostics['CrashWatch']", WRAPPER)
        # Setup runs after the debugger environment is chosen, the watcher after setup.
        self.assertLess(WRAPPER.index("diagnostics['environment']"),
                        WRAPPER.index("diagnostics['prepare_crash_diagnostics']"))
        self.assertLess(WRAPPER.index("diagnostics['prepare_crash_diagnostics']"),
                        WRAPPER.index("diagnostics['start_crash_watch']"))

    def test_standalone_prefix_prints_safe_exports_on_fallback(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(os.environ, PORTWYN_CRASH_DIAGNOSTICS='1', STEAM_COMPAT_DATA_PATH=directory,
                       WINEDLLOVERRIDES='d3d11=n;winedbg.exe=b', DISPLAY='')
            # /run/portwyn/windows-crashes doesn't exist on the test host.
            result = subprocess.run(
                ['python3', '-I', str(ROOT / 'guest/runtime/portwyn-game-diagnostics'), 'prefix', '/bin/false', 'game.exe'],
                env=env, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('export PORTWYN_CRASH_DIAGNOSTICS=0', result.stdout)
        self.assertIn("export WINEDLLOVERRIDES='d3d11=n;winedbg.exe=d'", result.stdout)
        self.assertIn('PORTWYN_CRASH_DIAGNOSTICS:unavailable:', result.stderr)


if __name__ == '__main__':
    unittest.main()
