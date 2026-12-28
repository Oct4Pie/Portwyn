"""Shared replay/game policy, persistence, eviction and real exec inheritance."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import fcntl
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import struct
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[3]
HELPER = ROOT / 'guest/runtime/portwyn-shader-cache'
CACHE = runpy.run_path(str(HELPER))


def finished_replay(*_args, **_kwargs):
    """A replay process that has already exited successfully."""
    return mock.Mock(pid=0, wait=mock.Mock(return_value=0))


class ShaderCacheTests(unittest.TestCase):
    def test_recording_identity_rejects_paths_and_preserves_portable_cache_location(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            program = str(Path(home) / 'Portable/App.exe')
            title = CACHE['launch_identity']('', program)
            self.assertRegex(title, '^exe-[0-9a-f]{64}$')
            game = CACHE['environment'](env, '', program, False)
            replay = CACHE['environment'](env, title, '/different/replayer', True)
            self.assertEqual(game['PORTWYN_SHADER_CACHE_ROOT'], replay['PORTWYN_SHADER_CACHE_ROOT'])
            self.assertEqual(str(CACHE['recording_namespace'](env, title)), game['PORTWYN_SHADER_CACHE_ROOT'])
            for invalid in ['../App.exe', 'exe-' + 'A' * 64, 'exe-' + 'a' * 63,
                            '0', '042', '4294967296', '/tmp/App.exe']:
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    CACHE['recording_namespace'](env, invalid)

    def test_real_portable_replay_keeps_app_settings_and_cache_arm(self):
        self.portable_replay_case(False)

    def test_exact_portable_replay_orders_creates_after_app_on_policy(self):
        actual = self.portable_replay_case(True, exact=True)
        self.assertEqual(actual['create'], 'sync')
        self.assertEqual(actual['prewarm'], '2')

    def test_background_replay_does_not_join_the_launch_replay_lock(self):
        self.portable_replay_case(True, exact=True, prepared=True)
        result=self.portable_replay_case(True, exact=True, prepared='4')
        cpus=len(os.sched_getaffinity(0)) if hasattr(os,'sched_getaffinity') else os.cpu_count()
        self.assertEqual(result['threads'],min(cpus,4))

    def portable_replay_case(self, faster, exact=False, prepared=False):
        from tools.tests.guest import test_title_routes as routes
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            tool = root / 'tool'
            tool.mkdir()
            for name in ('portwyn-shader-cache', 'portwyn-game-diagnostics', 'portwyn-title-routes', 'portwyn-title-key', 'portwyn-store-steam', 'portwyn-store-heroic'):
                shutil.copyfile(ROOT / 'guest/runtime' / name, tool / name)
            (tool / 'graphics-profile-env').write_text('export VN_PORTWYN_HOST_LANE=kosmickrisp\n')
            cmdline = root / 'cmdline'
            cmdline.write_text('portwyn.vulkan_lane=kosmickrisp')
            title = CACHE['launch_identity']('', str(root / 'Portable/App.exe'))
            profiles = dict.fromkeys(routes.MODULE['KEYS'], '')
            profiles['PORTWYN_API_D3D11_PROFILE'] = 'dxvk-kosmickrisp'
            snapshot = routes.snapshot_v3(profiles)
            snapshot['compilation_defaults'] = dict(faster_shader_preparation=True)
            snapshot['titles'] = routes.snapshot_v3(profiles, {title: dict(
                profiles=profiles, faster_shader_preparation=faster)})['titles']
            policy = root / 'routes.json'
            policy.write_text(json.dumps(snapshot))
            outer = self.env(home) | dict(PATH=os.environ['PATH'],
                PORTWYN_STEAM_TOOL_ROOT=str(tool), XDG_CACHE_HOME=home,
                PORTWYN_COMPILE_CACHE_BASE=home)
            if exact:
                # The outer precompile request sets sync before app settings.
                # The final replay entry must restore it after those settings.
                outer.update(VN_PORTWYN_PIPELINE_CREATE='sync', PORTWYN_FOSSILIZE_PREWARM='1')
            with mock.patch.dict(os.environ, outer):
                selected = routes.MODULE['selection'](policy, title)
            outer.update(selected)
            expected = CACHE['environment'](outer, title, str(root/'Portable/App.exe'), False)
            outer.update(expected)
            if prepared:
                outer['PORTWYN_PREPARED_SHADER_THREADS']='1' if prepared is True else prepared
            # Execute the actual shell/cache replay path, stopping before Wine.
            source = (ROOT / 'guest/runtime/proton-run').read_text()
            source = source[:source.index('# A crashing game')]
            source = source.replace('/proc/cmdline', str(cmdline)).replace(
                '/mnt/mac/Shared/PortwynSettings/graphics-title-routes.json', str(policy))
            launcher = tool / 'proton-run'
            launcher.write_text(source)
            replayer = tool / 'native-replayer'
            replayer.write_text('#!' + sys.executable + '\nimport os,json,sys\n'
                'print(json.dumps(dict(cache=os.environ["PORTWYN_SHADER_CACHE_ROOT"],'
                'threads=int(sys.argv[sys.argv.index("--num-threads")+1]),'
                'faster=os.environ["PORTWYN_FASTER_SHADER_PREPARATION"],'
                'create=os.environ.get("VN_PORTWYN_PIPELINE_CREATE"),'
                'prewarm=os.environ.get("PORTWYN_FOSSILIZE_PREWARM"))))\n')
            replayer.chmod(0o755)
            with (Path(expected['PORTWYN_SHADER_CACHE_ROOT'])/'.replay.lock').open('a') as launch_lock:
                if prepared:fcntl.flock(launch_lock,fcntl.LOCK_EX)
                result = subprocess.run(['sh', str(launcher), '--shader-replay', title, str(replayer)],
                                        env=outer, capture_output=True, text=True,timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            actual = json.loads(result.stdout.splitlines()[-1])
            self.assertEqual(actual['cache'], expected['PORTWYN_SHADER_CACHE_ROOT'])
            self.assertEqual(actual['faster'], str(int(faster)))
            return actual

    def test_replay_recovers_only_zero_filled_record_tail_without_editing_source(self):
        magic = b'\x81FOSSILIZEDB\0\0\0\x06'
        record = b'0' * 39 + b'1' + struct.pack('<IIII', 2, 1, 0, 2) + b'{}'
        valid = magic + record
        with tempfile.TemporaryDirectory() as home:
            source = Path(home) / 'steamapprun_recorded.foz'
            env = self.env(home)
            env['PORTWYN_SHADER_CACHE_ROOT'] = str(Path(home) / 'namespace')
            for suffix, recover in [(b'', False), (b'\0' * 1502, True),
                                    (b'\0' * 56 + b'bad' + b'\0' * 56, False)]:
                original = valid + suffix
                source.write_bytes(original)
                with contextlib.redirect_stderr(io.StringIO()):
                    selected = CACHE['replay_cache_input'](str(source), env)
                self.assertEqual(source.read_bytes(), original)
                self.assertEqual(selected != str(source), recover)
                if recover:
                    self.assertEqual(Path(selected).read_bytes(), valid)

    def test_replay_keeps_valid_payload_that_ends_in_zeros(self):
        magic = b'\x81FOSSILIZEDB\0\0\0\x06'
        record = b'0' * 40 + struct.pack('<IIII', 128, 1, 0, 128) + b'\0' * 128
        with tempfile.TemporaryDirectory() as home:
            source = Path(home) / 'steamapprun_recorded.foz'
            source.write_bytes(magic + record)
            self.assertEqual(CACHE['replay_cache_input'](str(source), self.env(home)), str(source))

    def test_explicit_byte_budget_has_no_512m_namespace_cliff(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env['PORTWYN_SHADER_CACHE_BUDGET_MB'] = '32768'
            game = CACHE['environment'](env, '230410', '/game.exe', False)
            self.assertEqual(game['MESA_SHADER_CACHE_MAX_SIZE'], '32768M')
            self.assertEqual(CACHE['cache_budget'](env), 32 * 1024**3)
            self.assertEqual(CACHE['cache_budget']({}), 16 * 1024**3)
            for value in ('0', '-1', '2G', 'invalid'):
                with self.assertRaises(ValueError):
                    CACHE['cache_budget']({'PORTWYN_SHADER_CACHE_BUDGET_MB': value})

    def env(self, home, lane='kosmickrisp'):
        return dict(HOME=str(home), PORTWYN_VULKAN_LANE=lane,
                    VN_PORTWYN_HOST_LANE=lane, PORTWYN_GRAPHICS_PROFILE='composed',
                    PORTWYN_API_D3D11_PROFILE='dxvk-'+lane,
                    PORTWYN_DESKTOP_PROFILE='opengl-virgl', PORTWYN_PROCESS_APIS='d3d11')

    def test_game_and_replay_share_persistent_backend_isolated_path(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env = self.env(home)
            game = CACHE['environment'](env, '230410', '/game.exe', False)
            marker = Path(game['MESA_SHADER_CACHE_DIR']) / 'pipeline'
            marker.write_bytes(b'cached')
            replay = CACHE['environment'](env, '230410', '/fossilize_replay', True)
            self.assertEqual(game, replay)
            self.assertEqual(marker.read_bytes(), b'cached')
            self.assertIn('previously_seen=1', log.getvalue())
            other = CACHE['environment'](self.env(home, 'moltenvk'), '230410', '/game.exe', False)
            self.assertNotEqual(game['MESA_SHADER_CACHE_DIR'], other['MESA_SHADER_CACHE_DIR'])
            self.assertNotIn('prefix', game['MESA_SHADER_CACHE_DIR'])

    def test_route_receipt_restores_imported_api_and_invalidates_on_policy_change(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(PORTWYN_API_D3D11_PROFILE='dxmt', PORTWYN_PROCESS_APIS='d3d12')
            CACHE['environment'](env, '42', '/game.exe', False)
            self.assertEqual(CACHE['replay_apis'](env, '42'), 'd3d12')
            env['PORTWYN_API_D3D9_PROFILE'] = 'dxvk-moltenvk'
            with self.assertRaisesRegex(ValueError, 'needs-game-route-receipt'):
                CACHE['replay_apis'](env, '42')

    def test_first_replay_requires_unambiguous_lane(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            self.assertEqual(CACHE['replay_apis'](env, '42'), '')
            env['PORTWYN_API_D3D12_PROFILE'] = 'vkd3d-proton-moltenvk'
            with self.assertRaisesRegex(ValueError, 'multiple-API-lanes'):
                CACHE['replay_apis'](env, '42')

    def test_explicit_diagnostics_keep_disabled_and_boot_local_paths(self):
        with tempfile.TemporaryDirectory() as home:
            for explicit in ({'MESA_SHADER_CACHE_DISABLE': 'true'}, {'MESA_SHADER_CACHE_DIR': '/run/test'}):
                self.assertEqual(CACHE['environment'](self.env(home) | explicit, '42', '/x', False), {})

    def test_non_vulkan_profiles_do_not_require_or_invent_a_lane(self):
        with tempfile.TemporaryDirectory() as home:
            for profile in ('dxmt', 'opengl-virgl', 'wined3d', 'opengl-software'):
                env = dict(HOME=home, PORTWYN_GRAPHICS_PROFILE=profile)
                self.assertEqual(CACHE['environment'](env, '42', '/x', False), {})

    def test_steam_probe_preserves_discovery_cache_and_does_not_record_a_game_route(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            directory = str(Path(home) / 'Steam/shader_cache_temp_dir_d3d11_64')
            env = self.env(home) | dict(PORTWYN_STEAM_DRIVER_PROBE='1', MESA_SHADER_CACHE_DIR=directory)
            self.assertEqual(CACHE['environment'](env, '', '/Steam/bin/d3ddriverquery64.exe', False), {})
            self.assertEqual(env['MESA_SHADER_CACHE_DIR'], directory)
            self.assertFalse(CACHE['root'](env).exists())
            self.assertIn('preserve-discovery-directory', log.getvalue())

    def test_real_launcher_distinguishes_steam_probe_from_game_and_skips_probe_precompile(self):
        with tempfile.TemporaryDirectory() as home:
            tool = Path(home) / 'tool'; tool.mkdir()
            for name in ('portwyn-shader-cache', 'portwyn-game-diagnostics', 'portwyn-title-key', 'portwyn-store-steam', 'portwyn-store-heroic'):
                (tool / name).write_text((ROOT / 'guest/runtime' / name).read_text())
            (tool / 'portwyn-title-routes').write_text('')
            (tool / 'graphics-profile-env').write_text('export VN_PORTWYN_HOST_LANE=kosmickrisp\necho PROFILE_NOTICE\n')
            cmdline = Path(home) / 'cmdline'
            cmdline.write_text('portwyn.vulkan_lane=kosmickrisp portwyn.api_profile_d3d11=dxvk-kosmickrisp')
            source = (ROOT / 'guest/runtime/proton-run').read_text()
            source = source[:source.index('# A crashing game')]
            source = source.replace('/proc/cmdline', str(cmdline)).replace(
                '/mnt/mac/Shared/PortwynSettings/graphics-routes.env', str(Path(home) / 'no-live-routes'))
            source += '\npython3 - <<\'PY\'\nimport os,json\nprint(json.dumps({k:os.environ.get(k) for k in ["MESA_SHADER_CACHE_DIR", "PORTWYN_STEAM_DRIVER_PROBE", "PORTWYN_SHADER_CACHE_ROOT", "SteamAppId", "SteamGameId", "PROTON_LOG", "PORTWYN_CRASH_DIAGNOSTICS", "PORTWYN_SHADER_PRECOMPILE", "PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY"]}))\nPY\n'
            launcher = tool / 'proton-run'; launcher.write_text(source)
            discovery = str(Path(home) / 'Steam/shader_cache_temp_dir_d3d11_64')
            for name, probe, precompile in [('d3ddriverquery64.exe', True, 'available'),
                                           ('game.exe', False, None), ('game.exe', False, 'off')]:
                program = Path(home) / name; program.touch()
                env = self.env(home) | dict(
                    PATH=os.environ['PATH'], PORTWYN_STEAM_TOOL_ROOT=str(tool),
                    MESA_SHADER_CACHE_DIR=discovery, PORTWYN_STEAM_DRIVER_PROBE='1',
                    PROTON_LOG='1', PORTWYN_CRASH_DIAGNOSTICS='1',
                    SteamAppId='42', STEAM_COMPAT_APP_ID='42', SteamGameId='42',
                    PORTWYN_SHADER_CAPTURE_APPLICATION='game.exe',
                    STEAM_COMPAT_CLIENT_INSTALL_PATH=str(Path(home) / 'Steam'))
                if precompile is not None:
                    env['PORTWYN_SHADER_PRECOMPILE'] = precompile
                if probe:
                    for key in ('SteamAppId', 'STEAM_COMPAT_APP_ID', 'SteamGameId'):
                        env.pop(key)
                result = subprocess.run(['sh', str(launcher), '--steam', 'run', str(program)],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                value = json.loads(result.stdout.splitlines()[-1])
                self.assertEqual(value['PORTWYN_STEAM_DRIVER_PROBE'], '1' if probe else None)
                self.assertEqual(value['SteamAppId'], None if probe else '42')
                self.assertEqual(value['SteamGameId'], None if probe else '42')
                if probe:
                    self.assertNotIn('PROFILE_NOTICE', result.stdout)
                    self.assertIn('PROFILE_NOTICE', result.stderr)
                    self.assertEqual(value['PROTON_LOG'], '0')
                    self.assertEqual(value['PORTWYN_CRASH_DIAGNOSTICS'], '0')
                    self.assertEqual(value['MESA_SHADER_CACHE_DIR'], discovery)
                    self.assertIsNone(value['PORTWYN_SHADER_CACHE_ROOT'])
                else:
                    self.assertNotEqual(value['MESA_SHADER_CACHE_DIR'], discovery)
                    self.assertIsNotNone(value['PORTWYN_SHADER_CACHE_ROOT'])
                    self.assertEqual(value['PORTWYN_SHADER_PRECOMPILE'], precompile or 'recorded')
                    self.assertEqual(value['PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY'],
                                     None if precompile else '1')
                    if precompile is None:
                        self.assertIn('no-available-databases:first-use-compilation-remains', result.stderr)

    def test_steam_restores_trusted_boot_cache_policy_after_sanitization(self):
        policy = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-steam-policy'))
        for mode in ('disabled', 'ephemeral-bounded'):
            cmdline = f'portwyn.graphics_cache={mode} portwyn.cache_key=sha256-{"a"*64}'
            with tempfile.TemporaryDirectory() as home, \
                 mock.patch.dict(os.environ, {'HOME': home}, clear=True), \
                 mock.patch.object(sys, 'argv', ['policy', 'run', 'run', '/game.exe']), \
                 mock.patch.object(Path, 'read_text', return_value=cmdline), \
                 mock.patch.object(os, 'execve') as execute:
                policy['main']()
                env = execute.call_args.args[2]
                if mode == 'disabled':
                    self.assertEqual(env['DXVK_SHADER_CACHE'], '0')
                    self.assertEqual(env['VKD3D_SHADER_CACHE_PATH'], '0')
                else:
                    self.assertEqual(env['DXVK_SHADER_CACHE_PATH'], '/run/portwyn/graphics-cache/'+('a'*64)+'/dxvk')

    def test_cleanup_preserves_leased_namespace_and_outside_symlink(self):
        with tempfile.TemporaryDirectory() as home:
            base = CACHE['root'](self.env(home))
            old = base / 'steam-1/moltenvk'
            busy = base / 'steam-2/kosmickrisp'
            outside = Path(home) / 'save'
            outside.mkdir(); (outside / 'save.dat').write_bytes(b'SAVE')
            for directory in (old, busy):
                directory.mkdir(parents=True); (directory / 'data').write_bytes(b'x'*100)
            (base / 'steam-3').symlink_to(outside, target_is_directory=True)
            with (busy / '.lease').open('a') as lease:
                fcntl.flock(lease, fcntl.LOCK_SH)
                CACHE['prune'](base, 1)
                self.assertFalse(old.exists())
                self.assertTrue(busy.exists())
                self.assertEqual((outside / 'save.dat').read_bytes(), b'SAVE')

    def cleanup_case(self, home):
        """A store over its budget: an old title, one in use, and the one to launch."""
        env = self.env(home) | {'PORTWYN_SHADER_CACHE_BUDGET_MB': '1'}
        base = CACHE['root'](env)
        lanes = [base / f'steam-{n}/kosmickrisp' for n in (1, 2, 3)]
        for index, lane in enumerate(lanes):
            (lane / 'mesa/00').mkdir(parents=True)
            (lane / 'mesa/00/entry').write_bytes(b'x' * 700_000)
            os.utime(lane, ns=(index * 10**9, index * 10**9))
        return env | {'PORTWYN_SHADER_CACHE_ROOT': str(lanes[2])}, base, lanes

    def test_a_launch_never_measures_the_store_and_cleanup_follows_the_game(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env, base, (old, busy, current) = self.cleanup_case(home)
            clean = lambda: CACHE['cleanup_due'](base, CACHE['prune'])
            self.assertFalse(clean())
            measure = mock.Mock(side_effect=AssertionError('measured at launch'))
            with mock.patch.dict(CACHE['lease_namespace'].__globals__, namespace_bytes=measure):
                game = CACHE['lease_namespace'](env)
            self.assertFalse(clean(), 'the game still runs')
            self.assertTrue(old.exists())
            game.close()
            with (busy / '.lease').open('a') as lease:
                fcntl.flock(lease, fcntl.LOCK_SH)
                self.assertTrue(clean())
                self.assertEqual([lane.exists() for lane in (old, busy, current)], [False, True, False])
            self.assertLessEqual(CACHE['namespace_bytes'](base), 1024**2)
            self.assertEqual(list(base.glob('.evicted-*')), [])
            self.assertIn('PORTWYN_SHADER_CACHE_EVICTED:', log.getvalue())
            self.assertFalse(clean(), 'one cleanup for each request')

    def test_a_long_game_or_a_store_nobody_serves_still_gets_cleaned(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, base, (old, busy, current) = self.cleanup_case(home)
            marker = base / '.cleanup-due'
            def age(seconds):
                request = json.loads(marker.read_text())
                marker.write_text(json.dumps(request | {'since': request['since'] - seconds}))
            game = CACHE['lease_namespace'](env)
            age(CACHE['CLEANUP_WAIT'] + 1)
            self.assertTrue(CACHE['cleanup_due'](base, CACHE['prune']))
            self.assertEqual([lane.exists() for lane in (old, busy, current)], [False, False, True])
            game.close()
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, base, (old, busy, current) = self.cleanup_case(home)
            marker = base / '.cleanup-due'
            CACHE['lease_namespace'](env).close()
            age(CACHE['CLEANUP_UNATTENDED'] - 60)
            CACHE['lease_namespace'](env).close()
            self.assertTrue(old.exists())
            age(120)  # a later launch keeps the first request's time
            CACHE['lease_namespace'](env).close()
            self.assertEqual([lane.exists() for lane in (old, busy, current)], [False, False, True])
            self.assertFalse(marker.exists())

    def test_a_cleanup_under_way_neither_blocks_nor_removes_a_new_launch(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, base, (old, busy, current) = self.cleanup_case(home)
            launched, measure = [], CACHE['namespace_bytes']
            def measured(directory):
                size = measure(directory)
                if directory == old:  # the oldest title starts and ends while the store is measured
                    CACHE['lease_namespace'](env | {'PORTWYN_SHADER_CACHE_ROOT': str(old)}).close()
                    launched.append(directory)
                return size
            with mock.patch.dict(CACHE['evict'].__globals__, namespace_bytes=measured):
                CACHE['prune'](base, 1024**2)
            self.assertEqual(launched, [old])
            self.assertEqual([lane.exists() for lane in (old, busy, current)], [True, False, False])

    def test_damaged_requests_and_a_full_disk_do_not_stop_a_launch(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, base, (old, _, current) = self.cleanup_case(home)
            marker = base / '.cleanup-due'
            for damage in ('', '[]', '{"since": "x"}', '{"since": 1}'):
                marker.write_text(damage)
                self.assertFalse(CACHE['cleanup_due'](base, CACHE['prune']))
                self.assertFalse(marker.exists())
            marker.write_text('{')
            CACHE['lease_namespace'](env).close()
            self.assertTrue(old.exists())
            with mock.patch.object(Path, 'write_text', side_effect=OSError(28, 'full')):
                CACHE['lease_namespace'](env).close()
            self.assertEqual((old.exists(), current.exists()), (False, True))

    def launch_environment(self, home, *, replay='0', **extra):
        env = self.env(home) | dict(PATH=os.environ['PATH'], VN_PORTWYN_HOST_LANE='kosmickrisp') | extra
        return subprocess.run([sys.executable, str(HELPER), 'launch-environment', '42', '/games/Game.exe', replay],
                              env=env, capture_output=True, text=True, timeout=20)

    def test_cache_folder_that_cannot_be_written_starts_the_game_without_it(self):
        with tempfile.TemporaryDirectory() as home:
            (Path(home) / 'blocked').write_text('')
            result = self.launch_environment(home, XDG_CACHE_HOME=str(Path(home) / 'blocked'))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('PORTWYN_SHADER_CACHE_UNAVAILABLE:', result.stderr)
            shell = subprocess.run(['/bin/sh', '-eu'], input=result.stdout + (
                'echo "$shader_title_id:$PORTWYN_SHADER_CACHE_ROOT:$MESA_SHADER_CACHE_DISABLE:'
                '$DXVK_SHADER_CACHE:$VKD3D_SHADER_CACHE_PATH"'), capture_output=True, text=True)
            self.assertEqual(shell.stdout.strip(), '42::true:0:0')
            # A replay has nothing else to do, and a missing driver stays an error.
            replay = self.launch_environment(home, replay='1', XDG_CACHE_HOME=str(Path(home) / 'blocked'))
            self.assertEqual(replay.returncode, 2)
            lane = self.launch_environment(home, VN_PORTWYN_HOST_LANE='')
            self.assertEqual(lane.returncode, 2)
            self.assertIn('missing-effective-lane', lane.stderr)

    def test_full_disk_keeps_an_existing_cache(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env = self.env(home) | dict(VN_PORTWYN_HOST_LANE='kosmickrisp')
            first = CACHE['environment'](env, '42', '/games/Game.exe', False)
            with mock.patch.object(Path, 'write_text', side_effect=OSError(28, 'full')):
                self.assertEqual(CACHE['environment'](env, '42', '/games/Game.exe', False), first)
            self.assertIn('route-receipt-skipped', log.getvalue())

    def test_failed_lease_starts_the_game_without_that_cache(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env = self.env(home) | dict(PORTWYN_SHADER_CACHE_ROOT=str(Path(home) / 'no'))
            started = mock.Mock()
            with mock.patch.dict(CACHE['execute'].__globals__,
                                 lease_namespace=mock.Mock(side_effect=OSError(28, 'full'))), \
                    mock.patch.object(os, 'execvpe', started):
                CACHE['execute'](env, ['game'])
            self.assertEqual(started.call_args.args[2]['PORTWYN_SHADER_CACHE_ROOT'], '')
            self.assertEqual(started.call_args.args[2]['MESA_SHADER_CACHE_DISABLE'], 'true')

    def fex_case(self, home, capability=True):
        marker = Path(home) / 'portwyn-fex-disk-cache'
        if capability:
            marker.write_text('format=32819\n')
        env = self.env(home) | {'PORTWYN_FEX_CACHE_BUDGET_MB': '4096'}
        return env, marker

    def test_persistent_fex_cache_gets_a_per_title_dos_path_namespace(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env, marker = self.fex_case(home)
            first = CACHE['fex_environment'](env, '230410', '/game.exe', 'portwyn.fex_cache=persistent', marker)
            directory = Path(first['PORTWYN_FEX_CACHE_ROOT'])
            self.assertEqual(directory, Path(home) / '.cache' / 'portwyn/fex/v1/steam-230410')
            self.assertEqual(first['FEX_DISKCACHE'], '1')
            self.assertEqual(first['FEX_DISKCACHEPATH'], 'Z:' + str(directory).replace('/', '\\') + '\\')
            self.assertEqual(first['FEX_DISKCACHEMAXFILESIZE'], str(1024**3))
            self.assertIn('state=cold', log.getvalue())
            bucket = directory / '4caac5e5d099b952'
            bucket.mkdir()
            (bucket / 'RWCacheDB_ced046adcda0cf7e.foz').write_bytes(b'x' * 100)
            other = CACHE['fex_environment'](env, '', str(Path(home) / 'App.exe'), 'portwyn.fex_cache=persistent', marker)
            self.assertNotEqual(other['PORTWYN_FEX_CACHE_ROOT'], first['PORTWYN_FEX_CACHE_ROOT'])
            CACHE['fex_environment'](env, '230410', '/game.exe', 'portwyn.fex_cache=persistent', marker)
            self.assertIn('state=warm', log.getvalue())

    def test_game_only_afp_keeps_both_machine_buckets_for_this_launch(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, marker = self.fex_case(home)
            key = 'FEX_DISKCACHEPRUNESTALEENTRIES'

            def exports(settings, mode='persistent'):
                return CACHE['fex_environment'](settings, '230410', '/game.exe',
                                                'portwyn.fex_cache=' + mode, marker)

            normal = exports(env)
            self.assertNotIn(key, normal)
            trial = env | {'PORTWYN_FEX_DISABLE_AFP': '1'}
            self.assertEqual(exports(trial), normal | {key: '0'})
            self.assertEqual(exports(trial | {key: '1'}), normal)
            self.assertEqual(exports(trial, 'disabled'), {})
            self.assertEqual(exports(env | {'PORTWYN_FEX_DISABLE_AFP': '0'}), normal)

    def test_fex_cache_stays_off_without_persistent_mode_or_capability(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env, marker = self.fex_case(home)
            for cmdline in ('', 'portwyn.fex_cache=disabled', 'portwyn.fex_cache=ephemeral-bounded'):
                self.assertEqual(CACHE['fex_environment'](env, '230410', '/game.exe', cmdline, marker), {})
            missing = Path(home) / 'absent'
            self.assertEqual(CACHE['fex_environment'](env, '230410', '/game.exe', 'portwyn.fex_cache=persistent', missing), {})
            self.assertIn('persistent-unsupported', log.getvalue())
            self.assertFalse((Path(home) / '.cache' / 'portwyn/fex').exists())

    def test_full_fex_namespace_restarts_only_when_no_launch_holds_it(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env, marker = self.fex_case(home)
            values = CACHE['fex_environment'](env, '230410', '/game.exe', 'portwyn.fex_cache=persistent', marker)
            env = env | values | {'FEX_DISKCACHEMAXFILESIZE': str(1024 * 1024)}
            directory = Path(values['PORTWYN_FEX_CACHE_ROOT'])
            database = directory / '4caac5e5d099b952/RWCacheDB_ced046adcda0cf7e.foz'
            database.parent.mkdir()
            database.write_bytes(b'x' * (1024 * 1024 - 100))
            with (directory / '.lease').open('a') as busy:
                fcntl.flock(busy, fcntl.LOCK_SH)
                lease = CACHE['lease_fex_namespace'](env)
                lease.close()
            self.assertTrue(database.exists())
            lease = CACHE['lease_fex_namespace'](env)
            lease.close()
            self.assertFalse(database.exists())
            self.assertTrue(directory.is_dir())
            self.assertIn('PORTWYN_FEX_CACHE_RESET:reason=full', log.getvalue())

    def test_a_fex_launch_only_asks_for_cleanup(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, _ = self.fex_case(home)
            base = CACHE['fex_root'](env)
            for name in ('steam-1', 'steam-2'):
                (base / name / 'bucket').mkdir(parents=True)
                (base / name / 'bucket/data').write_bytes(b'x' * 700_000)
            env |= {'PORTWYN_FEX_CACHE_BUDGET_MB': '1', 'PORTWYN_FEX_CACHE_ROOT': str(base / 'steam-2')}
            game = CACHE['lease_fex_namespace'](env)
            self.assertTrue((base / 'steam-1').exists())
            game.close()
            self.assertTrue(CACHE['cleanup_due'](base, CACHE['prune_fex']))
            self.assertEqual([(base / name).exists() for name in ('steam-1', 'steam-2')], [False, True])

    def test_fex_budget_evicts_oldest_inactive_title_and_keeps_saves(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, _ = self.fex_case(home)
            base = CACHE['fex_root'](env)
            old, busy, current = (base / name for name in ('steam-1', 'steam-2', 'portable-abc'))
            for index, directory in enumerate((old, busy, current)):
                directory.mkdir(parents=True)
                (directory / 'data').write_bytes(b'x' * 100)
                os.utime(directory, ns=(index * 10**9, index * 10**9))
            outside = Path(home) / 'save'
            outside.mkdir(); (outside / 'save.dat').write_bytes(b'SAVE')
            (base / 'steam-3').symlink_to(outside, target_is_directory=True)
            with (busy / '.lease').open('a') as lease:
                fcntl.flock(lease, fcntl.LOCK_SH)
                CACHE['prune_fex'](base, 1, keep=current)
            self.assertFalse(old.exists())
            self.assertTrue(busy.exists())
            self.assertTrue(current.exists())
            self.assertEqual((outside / 'save.dat').read_bytes(), b'SAVE')

    def test_execute_holds_the_fex_lease_for_the_launched_process(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()):
            env, marker = self.fex_case(home)
            env = env | CACHE['fex_environment'](env, '230410', '/game.exe', 'portwyn.fex_cache=persistent', marker)
            env['PATH'] = os.environ.get('PATH', '/usr/bin:/bin')
            probe = [sys.executable, '-c',
                     'import fcntl,sys\n'
                     'f=open(sys.argv[1],"a")\n'
                     'try:\n fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)\nexcept BlockingIOError:\n print("held")\n',
                     str(Path(env['PORTWYN_FEX_CACHE_ROOT']) / '.lease')]
            result = subprocess.run([sys.executable, '-I', str(HELPER), 'execute', *probe], env=env,
                                    capture_output=True, text=True, timeout=30)
            self.assertEqual(result.stdout.strip(), 'held', result.stderr)

    def test_exec_retains_ipc_fd_and_replay_replaces_thread_limit(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(CACHE['environment'](env, '42', '/x', True))
            program = Path(home) / 'replayer'
            program.write_text('#!'+sys.executable+'\nimport os,sys,json\nprint(json.dumps(dict(args=sys.argv[1:],ipc=os.read(int(os.environ["IPC"]),4).decode(),wrappers={k:v for k,v in os.environ.items() if k.startswith(("FOSSILIZE_REPLAY_WRAP", "STEAM_FOSSILIZE_REPLAY_WRAP"))})))\n')
            program.chmod(0o755)
            read_fd, write_fd = os.pipe()
            try:
                os.write(write_fd, b'IPC!')
                env['IPC'] = str(read_fd)
                env.update(FOSSILIZE_REPLAY_WRAPPER='/must-not-reenter',
                           FOSSILIZE_REPLAY_WRAPPER_ORIGINAL_APP='/original',
                           STEAM_FOSSILIZE_REPLAY_WRAP='1')
                command = [sys.executable, '-I', str(HELPER), 'execute', sys.executable, '-I', str(HELPER), 'replay', str(program), '--num-threads', '18', '--num-threads=9', '--control-fd', str(read_fd)]
                result = subprocess.run(command, env=env, pass_fds=(read_fd,), capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                value = json.loads(result.stdout)
                self.assertEqual(value['ipc'], 'IPC!')
                self.assertEqual(value['wrappers'], {})
                threads = str(len(os.sched_getaffinity(0)) if hasattr(os, 'sched_getaffinity') else os.cpu_count())
                self.assertEqual(value['args'], ['--control-fd', str(read_fd), '--num-threads', threads])
                self.assertIn('PORTWYN_SHADER_REPLAY:jobs=1:threads=' + threads, result.stderr)
            finally:
                os.close(read_fd); os.close(write_fd)

    def test_replay_keeps_downloads_by_default_and_recorded_scope_is_explicit(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(CACHE['environment'](env, '42', '/x', True))
            program = Path(home) / 'replayer'
            program.write_text('#!'+sys.executable+'\nimport sys,json\nprint(json.dumps(sys.argv[1:]))\n')
            program.chmod(0o755)
            cache = home + '/steamapps/shadercache/42/fozpipelinesv6/'
            own = cache + 'steamapprun_pipeline_cache.1/steamapp_pipeline_cache.foz'
            downloaded = cache + 'steam_pipeline_cache.foz'
            run = lambda *databases: subprocess.run(
                [sys.executable, '-I', str(HELPER), 'replay', str(program), *databases, '--master-process'],
                env=env, capture_output=True, text=True)
            mixed = run(downloaded, own)
            self.assertEqual(mixed.returncode, 0, mixed.stderr)
            self.assertEqual(json.loads(mixed.stdout)[:3], [downloaded, own, '--master-process'])
            only = run(downloaded)
            self.assertEqual(only.returncode, 0, only.stderr)
            self.assertEqual(json.loads(only.stdout)[:2], [downloaded, '--master-process'])
            env['PORTWYN_SHADER_REPLAY_SCOPE'] = 'recorded'
            mixed = run(downloaded, own)
            self.assertEqual(json.loads(mixed.stdout)[:2], [own, '--master-process'])
            only = run(downloaded)
            self.assertEqual((only.returncode, only.stdout), (0, ''))
            self.assertIn('skipped=no-recorded-databases', only.stderr)
            env['PORTWYN_SHADER_REPLAY_SCOPE'] = 'unknown'
            self.assertNotEqual(run(downloaded).returncode, 0)

    def test_exact_replay_completion_follows_effective_driver_without_editing_profile(self):
        with tempfile.TemporaryDirectory() as home:
            profile = Path(home) / 'device.json'
            captured = b'{"timelineSemaphore":false}'
            profile.write_bytes(captured)
            program = Path(home) / 'replayer'
            program.write_text('#!' + sys.executable + '\nimport os,json\n'
                               'print(json.dumps({k:os.environ.get(k) for k in '
                               '("PORTWYN_FOSSILIZE_PREWARM","PORTWYN_FOSSILIZE_DEVICE_PROFILE",'
                               '"VN_PORTWYN_PIPELINE_CREATE")}))\n')
            program.chmod(0o755)
            for lane, icd, expected, completion in (
                    ('kosmickrisp', '/pinned/virtio_icd.json', '2', 'kk-futures-binary-role'),
                    ('moltenvk', '/pinned/virtio_icd.json', '0', 'driver-create'),
                    # A guest software ICD takes precedence over a stale host lane.
                    ('kosmickrisp', '/pinned/lvp_icd.json', '0', 'driver-create')):
                with self.subTest(lane=lane, icd=icd):
                    env = self.env(home) | dict(VN_PORTWYN_HOST_LANE=lane,
                        VK_DRIVER_FILES=icd, PORTWYN_FOSSILIZE_PREWARM='1',
                        PORTWYN_FOSSILIZE_DEVICE_PROFILE=str(profile),
                        VN_PORTWYN_PIPELINE_CREATE='tracked')
                    result = subprocess.run([sys.executable, '-I', str(HELPER),
                        'replay', str(program)], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    child = json.loads(result.stdout)
                    self.assertEqual(child['PORTWYN_FOSSILIZE_PREWARM'], expected)
                    self.assertEqual(child['PORTWYN_FOSSILIZE_DEVICE_PROFILE'], str(profile))
                    self.assertEqual(child['VN_PORTWYN_PIPELINE_CREATE'], 'sync')
                    self.assertIn('completion=' + completion, result.stderr)
                    self.assertEqual(profile.read_bytes(), captured)
                    env['PORTWYN_FOSSILIZE_EXPECTED_LANE'] = (
                        'moltenvk' if lane == 'kosmickrisp' else 'kosmickrisp')
                    result = subprocess.run([sys.executable, '-I', str(HELPER),
                        'replay', str(program)], env=env, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('replay-lane-mismatch:', result.stderr)
                    self.assertEqual(profile.read_bytes(), captured)
            env.pop('PORTWYN_FOSSILIZE_EXPECTED_LANE')
            env['VN_PORTWYN_HOST_LANE'] = 'unknown'
            env['VK_DRIVER_FILES'] = '/pinned/unknown.json'
            result = subprocess.run([sys.executable, '-I', str(HELPER), 'replay', str(program)],
                                    env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('exact-prewarm-needs-effective-Vulkan-lane', result.stderr)


    def recording(self, directory, name='pipelines.1.foz', payload=b'{}'):
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / name
        path.write_bytes(b'\x81FOSSILIZEDB\0\0\0\x06' + b'0' * 40 +
                         struct.pack('<IIII', len(payload), 1, 0, len(payload)) + payload)
        return path

    def replay_fixture(self, home):
        base = Path(home)
        replayer = base / 'Steam/steamrtarm64/fossilize_replay'
        replayer.parent.mkdir(parents=True)
        replayer.write_text('#!/bin/sh\nexit 0\n')
        replayer.chmod(0o755)
        tool = base / 'tool'
        tool.mkdir()
        result = base / 'called.json'
        (tool / 'portwyn-steam-policy').write_text(
            'import os,sys,json\nfrom pathlib import Path\n'
            'Path(os.environ["RESULT"]).write_text(json.dumps(sys.argv[1:]))\n')
        env = self.env(home) | dict(STEAM_COMPAT_CLIENT_INSTALL_PATH=str(replayer.parents[1]),
                                   PORTWYN_STEAM_TOOL_ROOT=str(tool),
                                   PORTWYN_SHADER_PRECOMPILE='recorded', RESULT=str(result))
        return env, replayer, result

    def test_exact_precompile_never_walks_steam_databases(self):
        with tempfile.TemporaryDirectory() as home:
            env, replayer, result = self.replay_fixture(home)
            cache = Path(home) / 'steam-cache'
            cache.mkdir()
            own = cache / 'steamapp_42.foz'
            own.write_bytes(b'x' * 72)
            env.update(STEAM_COMPAT_SHADER_PATH=str(cache), PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY='1')
            rglob = Path.rglob

            def guard(path, *args, **kwargs):
                if path == cache:
                    self.fail('exact-only replay must not enumerate Steam shader files')
                return rglob(path, *args, **kwargs)

            with mock.patch.object(Path, 'rglob', guard), contextlib.redirect_stderr(io.StringIO()):
                CACHE['precompile']('42', env)
            self.assertFalse(result.exists())
            # Explicit recorded replay must still find and use that same Steam file.
            env.pop('PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY')
            with contextlib.redirect_stderr(io.StringIO()):
                CACHE['precompile']('42', env)
            self.assertEqual(json.loads(result.read_text()), ['replay', '42', str(replayer), str(own)])

    def test_private_recording_survives_source_removal_and_replays_without_steam_jobs(self):
        with tempfile.TemporaryDirectory() as home:
            env, replayer, result = self.replay_fixture(home)
            source = Path(home) / 'launch-private'
            original = self.recording(source / 'fossilize')
            (source / 'device').mkdir()
            profile = dict(schema=1, origin='portwyn-vkCreateDevice-capture-v1', complete=True)
            (source / 'device/device-1.json').write_text(json.dumps(profile))
            route = dict(schema_version=1, status='configured-before-game-exec', app_id='42')
            (source / 'route.json').write_text(json.dumps(route))
            original_data = original.read_bytes()
            imported = subprocess.run(
                [sys.executable, '-I', str(HELPER), 'import', '42', 'kosmickrisp', str(source)],
                env=env, capture_output=True, text=True)
            self.assertEqual(imported.returncode, 0, imported.stderr)
            destination = Path(imported.stdout.strip())
            manifest = json.loads((destination / 'manifest.json').read_text())
            self.assertEqual((manifest['app_id'], manifest['lane']), ('42', 'kosmickrisp'))
            self.assertEqual(manifest['device_profile'], 'retained-unverified')
            self.assertEqual(manifest['replay_feature_equivalence'], 'unverified')
            self.assertEqual(manifest['metal_pso_coverage'], 'unverified')
            self.assertEqual(json.loads((destination / 'route.json').read_text()), route)
            self.assertEqual(json.loads((destination / 'device-0001.json').read_text()), profile)
            self.assertEqual(original.read_bytes(), original_data)
            shutil.rmtree(source)
            self.assertFalse((Path(home) / 'Steam/steamapps/shadercache').exists())
            with contextlib.redirect_stderr(io.StringIO()) as log:
                CACHE['precompile']('42', env)
            self.assertEqual(json.loads(result.read_text()),
                             ['replay', '42', str(replayer), str(destination / '0000.foz')])
            self.assertEqual((destination / '0000.foz').read_bytes(), original_data)
            self.assertIn('retained-sets=1:retained-device-profiles=1', log.getvalue())
            self.assertIn('feature-profile-equivalence=unverified:metal-pso-coverage=unverified',
                          log.getvalue())
            self.assertNotIn(':complete:', log.getvalue())

    def test_import_and_replay_keep_title_and_lane_isolation(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            source = Path(home) / 'recording'
            self.recording(source)
            destination = CACHE['import_recording']('42', 'kosmickrisp', source, env)
            self.assertEqual(CACHE['retained_recordings']('42', env, 'recorded')[0],
                             [destination / '0000.foz'])
            self.assertEqual(CACHE['retained_recordings']('43', env, 'recorded'), ([], 0, 0))
            other = self.env(home, 'moltenvk')
            self.assertEqual(CACHE['retained_recordings']('42', other, 'recorded'), ([], 0, 0))
            env['PORTWYN_SHADER_CACHE_ROOT'] = str(destination.parent.parent)
            with self.assertRaisesRegex(ValueError, 'differs from the active'):
                CACHE['retained_recordings']('43', env, 'available')

    def test_import_rejects_incomplete_database_without_publishing_a_partial_set(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            source = Path(home) / 'recording'
            first = self.recording(source, 'a.foz')
            invalid = source / 'b.foz'
            valid = first.read_bytes()
            for data in (b'bad', valid[:-1], valid + b'\0' * 56, valid[:16]):
                invalid.write_bytes(data)
                with self.assertRaises(ValueError):
                    CACHE['import_recording']('42', 'kosmickrisp', source, env)
                store = CACHE['recording_namespace'](env, '42') / 'recordings'
                self.assertEqual(list(store.iterdir()), [])
                self.assertEqual(first.read_bytes(), valid)

    def test_import_rejects_wrong_title_symlinks_and_oversized_inputs(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            source = Path(home) / 'recording'
            self.recording(source / 'fossilize')
            route = source / 'route.json'
            route.write_text(json.dumps(dict(schema_version=1,
                                             status='configured-before-game-exec', app_id='43')))
            with self.assertRaisesRegex(ValueError, 'does not match'):
                CACHE['import_recording']('42', 'kosmickrisp', source, env)
            route.unlink()
            outside = self.recording(Path(home) / 'outside')
            (source / 'linked.foz').symlink_to(outside)
            with self.assertRaisesRegex(ValueError, 'not a regular file'):
                CACHE['import_recording']('42', 'kosmickrisp', source, env)
            (source / 'linked.foz').unlink()
            self.recording(source, 'large.foz', b'x' * (1024 * 1024))
            with self.assertRaisesRegex(ValueError, 'exceeds the configured cache budget'):
                CACHE['import_recording']('42', 'kosmickrisp', source,
                                          env | {'PORTWYN_SHADER_CACHE_BUDGET_MB': '1'})
            self.assertFalse(CACHE['root'](env).exists())

    def test_download_dependencies_stay_with_the_imported_set(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env = self.env(home)
            source = Path(home) / 'recording'
            self.recording(source, 'steamapp_pipeline_cache.foz')
            self.recording(source, 'steam_pipeline_cache.foz')
            destination = CACHE['import_recording']('42', 'kosmickrisp', source, env)
            self.assertEqual(len(CACHE['retained_recordings']('42', env, 'available')[0]), 2)
            self.assertEqual(CACHE['retained_recordings']('42', env, 'recorded'), ([], 0, 0))
            self.assertIn('skipped=download-dependent-set', log.getvalue())
            self.assertTrue((destination / '0000.foz').exists())

    def test_import_and_precompile_hold_the_namespace_lease_until_completion(self):
        with tempfile.TemporaryDirectory() as home:
            env, _, _ = self.replay_fixture(home)
            source = Path(home) / 'recording'
            self.recording(source)
            directory = CACHE['recording_namespace'](env, '42')
            checked = []
            def verify_lease():
                with (directory / '.lease').open('a') as lease:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                checked.append(True)
            copy = shutil.copyfileobj
            def copied(*args, **kwargs):
                verify_lease()
                return copy(*args, **kwargs)
            with mock.patch.object(shutil, 'copyfileobj', side_effect=copied):
                CACHE['import_recording']('42', 'kosmickrisp', source, env)
            with mock.patch.object(subprocess, 'Popen',
                                   side_effect=lambda *a, **k: finished_replay(verify_lease())):
                CACHE['precompile']('42', env)
            self.assertEqual(len(checked), 2)
            with (directory / '.lease').open('a') as lease:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_changed_recording_or_escaped_manifest_cannot_reach_replayer(self):
        with tempfile.TemporaryDirectory() as home:
            env, _, result = self.replay_fixture(home)
            source = Path(home) / 'recording'
            self.recording(source)
            destination = CACHE['import_recording']('42', 'kosmickrisp', source, env)
            manifest_path = destination / 'manifest.json'
            manifest = json.loads(manifest_path.read_text())
            manifest['databases'][0]['name'] = '../elsewhere.foz'
            manifest_path.write_text(json.dumps(manifest))
            CACHE['precompile']('42', env)
            manifest['databases'][0]['name'] = '0000.foz'
            manifest_path.write_text(json.dumps(manifest))
            (destination / '0000.foz').write_bytes(b'changed')
            CACHE['precompile']('42', env)
            self.assertFalse(result.exists())


    def test_import_detects_a_capture_writer_and_discards_the_partial_copy(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            source = Path(home) / 'recording'
            path = self.recording(source)
            copy = shutil.copyfileobj
            def changed(*args, **kwargs):
                copy(*args, **kwargs)
                with path.open('ab') as stream:
                    stream.write(b'active-writer')
            with mock.patch.object(shutil, 'copyfileobj', side_effect=changed):
                with self.assertRaisesRegex(ValueError, 'changed while copying'):
                    CACHE['import_recording']('42', 'kosmickrisp', source, env)
            store = CACHE['recording_namespace'](env, '42') / 'recordings'
            self.assertEqual(list(store.iterdir()), [])

    def test_independent_capture_sets_get_independent_replay_processes(self):
        with tempfile.TemporaryDirectory() as home:
            env, replayer, _ = self.replay_fixture(home)
            destinations = []
            for index in range(2):
                source = Path(home) / f'capture-{index}'
                self.recording(source)
                destinations.append(CACHE['import_recording']('42', 'kosmickrisp', source, env))
            with mock.patch.object(subprocess, 'run'), \
                    mock.patch.object(subprocess, 'Popen', side_effect=finished_replay) as replay:
                CACHE['precompile']('42', env)
            self.assertEqual(replay.call_count, 2)
            self.assertEqual({tuple(call.args[0][5:]) for call in replay.call_args_list},
                             {(str(replayer), str(path / '0000.foz')) for path in destinations})

    def test_precompile_does_not_override_a_probe_or_explicit_diagnostic_cache(self):
        with tempfile.TemporaryDirectory() as home:
            for policy in ({'PORTWYN_STEAM_DRIVER_PROBE': '1'},
                           {'MESA_SHADER_CACHE_DISABLE': 'true'},
                           {'MESA_SHADER_CACHE_DIR': '/run/diagnostic'}):
                env = self.env(home) | policy | {'PORTWYN_SHADER_PRECOMPILE': 'recorded'}
                CACHE['precompile']('42', env)
                self.assertFalse(CACHE['root'](env).exists())

    def test_precompile_uses_title_library_and_launches_after_replay_failure(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            client = root / 'Steam'
            replayer = client / 'steamrtarm64/fossilize_replay'
            replayer.parent.mkdir(parents=True)
            replayer.write_text('#!/bin/sh\nexit 0\n'); replayer.chmod(0o755)
            install = root / 'external/steamapps/common/Game'
            install.mkdir(parents=True)
            cache = install.parent.parent / 'shadercache/42/fozpipelinesv6'
            cache.mkdir(parents=True)
            own = cache / 'steamapprun_test.foz'; own.write_bytes(b'x' * 72)
            downloaded = cache / 'steam_pipeline_cache.foz'; downloaded.write_bytes(b'x' * 72)
            (cache / 'unrelated.foz').write_bytes(b'x' * 72)
            tool = root / 'tool'; tool.mkdir()
            result = root / 'called.json'
            (tool / 'portwyn-steam-policy').write_text(
                'import os,sys,json\nfrom pathlib import Path\n'
                'Path(os.environ["RESULT"]).write_text(json.dumps(dict(args=sys.argv[1:],'
                'scope=os.environ["PORTWYN_SHADER_REPLAY_SCOPE"],'
                'nested=os.environ["PORTWYN_SHADER_PRECOMPILE"],'
                'wrappers={k:v for k,v in os.environ.items() if k.startswith(("FOSSILIZE_REPLAY_WRAP", "STEAM_FOSSILIZE_REPLAY_WRAP"))})))\n'
                'sys.exit(int(os.environ.get("FAIL", "0")))\n')
            env = self.env(home) | dict(
                STEAM_COMPAT_CLIENT_INSTALL_PATH=str(client),
                STEAM_COMPAT_INSTALL_PATH=str(install), PORTWYN_STEAM_TOOL_ROOT=str(tool),
                PORTWYN_SHADER_PRECOMPILE='available', RESULT=str(result),
                FOSSILIZE_REPLAY_WRAPPER='/must-not-reenter',
                FOSSILIZE_REPLAY_WRAPPER_ORIGINAL_APP='/original', STEAM_FOSSILIZE_REPLAY_WRAP='1')
            with contextlib.redirect_stderr(io.StringIO()):
                CACHE['precompile']('42', env)
                call = json.loads(result.read_text())
                self.assertEqual(call['args'], ['replay', '42', str(replayer), str(downloaded), str(own)])
                self.assertEqual((call['scope'], call['nested']), ('available', 'off'))
                self.assertEqual(call['wrappers'], {})
                env['PORTWYN_SHADER_PRECOMPILE'] = 'recorded'
                CACHE['precompile']('42', env)
                self.assertEqual(json.loads(result.read_text())['args'][3:], [str(own)])
                env['FAIL'] = '7'
                with contextlib.redirect_stderr(io.StringIO()) as log:
                    self.assertIsNone(CACHE['precompile']('42', env))
                self.assertIn('PORTWYN_SHADER_PRECOMPILE:replay-failed:exit=7:replay-set=1/1:'
                              'launching-with-partial-cache', log.getvalue())
                env['PORTWYN_SHADER_PRECOMPILE'] = 'off'
                result.unlink()
                CACHE['precompile']('42', env)
                self.assertFalse(result.exists())

    def test_precompile_stops_a_slow_replay_at_the_budget_and_launches(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            client = root / 'Steam'
            replayer = client / 'steamrtarm64/fossilize_replay'
            replayer.parent.mkdir(parents=True)
            replayer.write_text('#!/bin/sh\nexit 0\n'); replayer.chmod(0o755)
            install = root / 'external/steamapps/common/Game'
            install.mkdir(parents=True)
            cache = install.parent.parent / 'shadercache/42/fozpipelinesv6'
            cache.mkdir(parents=True)
            (cache / 'steamapprun_test.foz').write_bytes(b'x' * 72)
            tool = root / 'tool'; tool.mkdir()
            started = root / 'started'
            # The replay forks a worker that would outlive a plain kill.
            (tool / 'portwyn-steam-policy').write_text(
                'import os,time\nfrom pathlib import Path\n'
                'Path(os.environ["STARTED"]).write_text(str(os.getpid()))\n'
                'os.fork()\ntime.sleep(60)\n')
            env = self.env(home) | dict(
                STEAM_COMPAT_CLIENT_INSTALL_PATH=str(client),
                STEAM_COMPAT_INSTALL_PATH=str(install), PORTWYN_STEAM_TOOL_ROOT=str(tool),
                PORTWYN_SHADER_PRECOMPILE='recorded', STARTED=str(started),
                PORTWYN_SHADER_PRECOMPILE_BUDGET_SECONDS='1')
            stderr = io.StringIO()
            began = time.monotonic()
            with contextlib.redirect_stderr(stderr):
                self.assertIsNone(CACHE['precompile']('42', env))
            self.assertLess(time.monotonic() - began, 15)
            self.assertIn('budget-reached:seconds=1', stderr.getvalue())
            pid = int(started.read_text())
            # macOS answers EPERM until it has collected the killed worker.
            deadline = time.monotonic() + 10
            with self.assertRaises(ProcessLookupError):
                while time.monotonic() < deadline:
                    with contextlib.suppress(PermissionError):
                        os.killpg(pid, 0)
                    time.sleep(0.01)
            env['PORTWYN_SHADER_PRECOMPILE_BUDGET_SECONDS'] = '0'
            with self.assertRaises(ValueError):
                CACHE['precompile']('42', env)

    def test_standalone_exact_replay_keeps_explicit_game_lane(self):
        with tempfile.TemporaryDirectory() as home:
            env, _, result = self.replay_fixture(home)
            title = CACHE['launch_identity']('', str(Path(home) / 'Game.exe'))
            env.update(PORTWYN_GAME_API='vulkan', VN_PORTWYN_HOST_LANE='moltenvk',
                       PORTWYN_API_VULKAN_PROFILE='venus-moltenvk',
                       VK_DRIVER_FILES='/pinned/virtio_icd.json')
            env.update(CACHE['environment'](env, title, 'Game.exe', False))
            directory = Path(env['PORTWYN_SHADER_CACHE_ROOT']) / 'recordings/capture-game'
            directory.mkdir(parents=True)
            profile = directory / 'profile.json'
            profile.write_text('{}')
            recording = directory / 'recording.foz'
            recording.write_bytes(b'x' * 72)
            job = dict(profile=profile, databases=[recording], association='successful-vkCreateDevice')
            binary = Path(env['PORTWYN_STEAM_TOOL_ROOT']) / 'portwyn-fossilize-replay-exact'
            binary.write_text('#!' + sys.executable + '\nimport os,json,sys\n'
                              'with open(os.environ["RESULT"], "w") as f:\n'
                              '    json.dump([os.environ["VN_PORTWYN_HOST_LANE"], '
                              'os.environ["PORTWYN_FOSSILIZE_PREWARM"], sys.argv[1]], f)\n')
            binary.chmod(0o755)
            scope = CACHE['precompile_leased'].__globals__
            with mock.patch.dict(scope, retained_recordings=lambda *a, **k: ([job], 1, 1),
                                 reconcile_device_captures=lambda *a, **k: None):
                CACHE['precompile'](title, env)
                self.assertEqual(json.loads(result.read_text()), ['moltenvk', '0', str(recording)])
                env['PORTWYN_GAME_API'] = 'auto'
                CACHE['precompile'](title, env)
                self.assertEqual(json.loads(result.read_text())[:2], ['replay', title])

    def own_recordings(self, home, made):
        """A played game's recordings: name -> (engine, time it was made)."""
        env, _, result = self.replay_fixture(home)
        tool = Path(env['PORTWYN_STEAM_TOOL_ROOT'])
        (tool / 'portwyn-steam-policy').write_text(
            'import os,sys,json\n'
            'keys=("PORTWYN_FOSSILIZE", "PORTWYN_SHADER", "VN_PORTWYN", "MESA", "VK_")\n'
            'with open(os.environ["RESULT"], "a") as log: log.write(json.dumps([sys.argv[1:], {k: v for k, v in '
            'os.environ.items() if k.startswith(keys) and "BUDGET" not in k}]) + "\\n")\n')
        (tool / 'exact').write_text('')
        store = CACHE['recording_namespace'](env, '42') / 'recordings'
        jobs = []
        for name, (engine, when) in made.items():
            directory = store / name
            directory.mkdir(parents=True)
            (directory / 'recording.foz').write_bytes(b'x' * 72)
            (directory / 'profile.json').write_text(json.dumps(dict(application=dict(engine=engine, name='Game.exe'))))
            os.utime(directory, (when, when))
            jobs.append(dict(databases=[directory / 'recording.foz'], profile=directory / 'profile.json',
                             association='successful-vkCreateDevice'))
        fakes = dict(retained_recordings=lambda *a, **k: (jobs, len(jobs), len(jobs)),
                     exact_replayer=lambda env: tool / 'exact', reconcile_device_captures=lambda *a, **k: None)
        return env, result, fakes

    def prepare(self, env, fakes):
        import signal
        before = signal.getsignal(signal.SIGTERM)
        try:
            with mock.patch.dict(CACHE['prepare'].__globals__, fakes), mock.patch.object(os, 'nice'), \
                    contextlib.redirect_stderr(io.StringIO()):
                return CACHE['prepare']('42', env)
        finally:
            signal.signal(signal.SIGTERM, before)

    def test_background_preparation_is_the_launch_replay_without_a_play(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            launch = env | dict(PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY='1')
            launch.update(CACHE['environment'](launch, '42', '/game.exe', False))
            with mock.patch.dict(CACHE['precompile'].__globals__, fakes), contextlib.redirect_stderr(io.StringIO()):
                self.assertTrue(CACHE['precompile']('42', launch))
            at_play = json.loads(result.read_text())
            result.unlink()
            namespace = Path(launch['PORTWYN_SHADER_CACHE_ROOT'])
            os.utime(namespace, (1000, 1000))
            receipt = CACHE['root'](env) / 'routes/steam-42.json'
            os.utime(receipt, (900, 900))
            worker = {key: value for key, value in env.items() if key != 'PORTWYN_SHADER_PRECOMPILE'}
            self.assertTrue(self.prepare(worker, fakes))
            command, settings = json.loads(result.read_text())
            self.assertEqual(command, at_play[0])
            # proton-run chooses the caches again for either replay.
            for key in ('MESA_SHADER_CACHE_DIR', 'MESA_SHADER_CACHE_MAX_SIZE'):
                at_play[1].pop(key)
            self.assertEqual(settings, at_play[1])
            # Eviction still counts from the last play.
            self.assertEqual(namespace.stat().st_mtime, 1000)

    def test_background_preparation_takes_only_shaders_the_game_still_asks_for(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {
                'capture-old-dxvk': ('DXVK', 150), 'capture-dxvk': ('DXVK', 250), 'capture-unknown': ('DXVK', 50),
                'capture-vkd3d': ('vkd3d', 150), 'capture-own': ('Source2', 50), 'capture-gl': ('mesa zink', 250)})
            names = lambda: [Path(json.loads(line)[0][-1]).parent.name for line in result.read_text().splitlines()]
            routes = lambda dxvk: {'dxvk-kosmickrisp': dxvk, 'vkd3d-proton-kosmickrisp': 'v1'}
            self.assertTrue(self.prepare(env, fakes))
            self.assertEqual(names(), ['capture-own'])
            result.unlink()
            for since, dxvk in ((100, 'd1'), (120, 'd1'), (200, 'd2')):
                CACHE['note_translators'](env, routes(dxvk), since)
            self.assertEqual([since for since, _ in CACHE['translator_history'](env)], [100, 200])
            self.assertTrue(self.prepare(env, fakes))
            self.assertEqual(names(), ['capture-dxvk', 'capture-vkd3d', 'capture-own'])

    def mac(self, home, result, settles=3):
        """The Mac's word, and a cache that takes `settles` replays to fill."""
        path = Path(home) / 'idle.json'
        folder = 14695981039346656037
        for byte in b'Game.exe':
            folder = (folder ^ byte) * 1099511628211 % 2**64
        word = dict(schema_version=1, driver='d' * 64, shaders={'dxvk-kosmickrisp': 'x'})
        cache = dict(made='m')

        def say(**changes):
            runs = len(result.read_text().splitlines()) if result.exists() else 0
            path.write_text(json.dumps(dict(word, checked=int(time.time()), caches={
                f'app-{folder:016x}': dict(cache, holds=str(min(runs, settles)))}) | changes))

        def next_words(count):
            self.assertEqual(count, 2)
            say()
            return CACHE['mac_word']()

        say()
        return say, cache, dict(MAC_WORD=path, TITLE_SETTINGS=Path(home) / 'routes.json', next_mac_words=next_words)

    def test_a_launch_skips_only_what_a_settled_replay_prepared(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            say, cache, scope = self.mac(home, result)
            fakes.update(scope)
            env['PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY'] = '1'
            directory = CACHE['recording_namespace'](env, '42')
            runs = lambda: len(result.read_text().splitlines()) if result.exists() else 0

            def launch():
                before = runs()
                with mock.patch.dict(CACHE['precompile'].__globals__, fakes), contextlib.redirect_stderr(io.StringIO()):
                    CACHE['precompile']('42', env)
                return runs() - before

            # A launch's own replay is no proof: it reports success before the cache is full.
            self.assertEqual((launch(), launch()), (1, 1))
            self.assertEqual(json.loads((directory / 'replayed.json').read_text()),
                             dict(schema_version=1, prepared=[], later=['capture-a']))
            result.unlink()
            say()
            self.assertTrue(self.prepare(env, fakes))
            self.assertEqual(runs(), 4)
            self.assertEqual((launch(), launch()), (0, 0))

            receipt = (directory / 'replayed.json').read_bytes()
            def again():
                (directory / 'replayed.json').write_bytes(receipt)
                return launch()
            cases = dict(driver=lambda: say(driver='e' * 64), translator=lambda: say(shaders={'dxvk-kosmickrisp': 'y'}),
                         trimmed=lambda: say(caches={}), silent=lambda: scope['MAC_WORD'].unlink(),
                         stale=lambda: say(checked=int(time.time()) - 400),
                         last_boot=lambda: say(checked=int(time.time() - time.monotonic()) - 100),
                         folder_made_again=lambda: (cache.update(made='n'), say()))
            for name, change in cases.items():
                with self.subTest(change=name):
                    say()
                    self.assertEqual(again(), 0)
                    change()
                    self.assertEqual(again(), 1)
            cache['made'] = 'm'
            say()
            settings = scope['TITLE_SETTINGS']
            settings.write_text(json.dumps(dict(generation=2, titles={'7': {'x': 1}})))
            self.assertEqual(again(), 0)
            settings.write_text(json.dumps(dict(generation=3, titles={'42': {'x': 1}})))
            self.assertEqual(again(), 1)
            # Another display, or a warning about another game.
            for key, value in (('frame_rate_limit_hz', 120), ('frame_rate_limit_automatic', True),
                               ('failed_routes', {'7': {'D3D11': ['x']}}), ('retina_full_apps', ['42']),
                               ('direct_scanout_apps', ['42']), ('upscaling_apps', {'42': 'quality'}),
                               ('frame_generation_apps', {'42': 60})):
                with self.subTest(setting=key):
                    settings.write_text(json.dumps({'generation': 4, 'titles': {}, key: value}))
                    self.assertEqual(again(), 0)
            settings.write_text(json.dumps(dict(generation=5, titles={}, compatibility_options={'x': 1})))
            self.assertEqual(again(), 1)
            settings.unlink()
            # A game from another store starts another copy of the tool.
            replayer = Path(home) / 'copy'
            replayer.write_text('')
            exact, fakes['exact_replayer'] = fakes['exact_replayer'], lambda env: replayer
            self.assertEqual(again(), 0)
            replayer.write_text('new')
            self.assertEqual(again(), 1)
            fakes['exact_replayer'] = exact
            recording = directory / 'recordings/capture-a/recording.foz'
            recording.write_bytes(b'y' * 73)
            self.assertEqual(again(), 1)

    def test_a_launch_before_the_macs_first_word_keeps_the_receipt(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            say, _, scope = self.mac(home, result)
            fakes.update(scope)
            env['PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY'] = '1'
            self.assertTrue(self.prepare(env, fakes))

            def launch():
                before = len(result.read_text().splitlines())
                with mock.patch.dict(CACHE['precompile'].__globals__, fakes), contextlib.redirect_stderr(io.StringIO()):
                    CACHE['precompile']('42', env)
                return len(result.read_text().splitlines()) - before

            scope['MAC_WORD'].unlink()
            self.assertEqual(launch(), 1)
            say()
            self.assertEqual(launch(), 0)

    def test_steam_games_can_read_the_macs_word_and_the_settings(self):
        steam = (ROOT / 'guest/runtime/portwyn-steam').read_text()
        shown = next(line for line in steam.splitlines() if line.startswith('export PRESSURE_VESSEL_FILESYSTEMS_RO='))
        folders = shown.rstrip('"').split('}')[-1].split(':')
        for file in (CACHE['MAC_WORD'], CACHE['TITLE_SETTINGS']):
            self.assertIn(str(file.parent), folders)

    def test_a_failed_launch_replay_takes_the_receipt_away(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            env['PORTWYN_SHADER_PRECOMPILE_EXACT_ONLY'] = '1'
            directory = CACHE['recording_namespace'](env, '42')
            for replay in ('raise SystemExit(3)', 'import time; time.sleep(60)'):
                with self.subTest(replay=replay):
                    (Path(env['PORTWYN_STEAM_TOOL_ROOT']) / 'portwyn-steam-policy').write_text(replay)
                    CACHE['write_receipt'](directory, {'p'}, ())
                    with mock.patch.dict(CACHE['precompile'].__globals__, fakes), \
                            contextlib.redirect_stderr(io.StringIO()):
                        CACHE['precompile']('42', env | dict(PORTWYN_SHADER_PRECOMPILE_BUDGET_SECONDS='1'))
                    self.assertFalse((directory / 'replayed.json').exists())

    def test_a_cache_that_never_settles_gets_no_receipt(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, fakes = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            counts = iter(range(100))
            fakes.update(mac_word=lambda: {1: 1}, next_mac_words=lambda count: {1: 1}, mac_cache=lambda job, word: next(counts))
            self.assertTrue(self.prepare(env, fakes))
            self.assertEqual(len(result.read_text().splitlines()), CACHE['SETTLING_REPLAYS'])
            self.assertFalse((CACHE['recording_namespace'](env, '42') / 'replayed.json').exists())

    def test_the_mac_must_speak_twice_after_a_replay(self):
        words = [dict(checked=1), dict(checked=1), None, dict(checked=2), dict(checked=2), dict(checked=3)]
        clock = [0]
        def sleep(seconds):
            clock[0] += seconds
        fake = SimpleNamespace(sleep=sleep, monotonic=lambda: clock[0])
        said = iter(words)
        with mock.patch.dict(CACHE['next_mac_words'].__globals__, time=fake, mac_word=lambda: next(said)):
            self.assertEqual(CACHE['next_mac_words'](2), dict(checked=3))
        with mock.patch.dict(CACHE['next_mac_words'].__globals__, time=fake, mac_word=lambda: dict(checked=1)):
            self.assertIsNone(CACHE['next_mac_words'](2))

    def test_stopping_background_preparation_stops_its_replay(self):
        with tempfile.TemporaryDirectory() as home:
            env, result, _ = self.own_recordings(home, {'capture-a': ('Source2', 100)})
            (Path(env['PORTWYN_STEAM_TOOL_ROOT']) / 'portwyn-steam-policy').write_text(
                'import os,time\nfrom pathlib import Path\nPath(os.environ["RESULT"]).write_text(str(os.getpid()))\ntime.sleep(60)\n')
            folder = CACHE['recording_namespace'](env, '42') / 'recordings/capture-a'
            script = Path(home) / 'run.py'
            script.write_text(
                'import os,runpy,sys\nfrom pathlib import Path\n'
                f'module=runpy.run_path({str(HELPER)!r}); scope=module["prepare"].__globals__\n'
                f'folder=Path({str(folder)!r})\n'
                'scope.update(exact_replayer=lambda env: "exact", reconcile_device_captures=lambda *a, **k: None,\n'
                '    retained_recordings=lambda *a, **k: ([dict(databases=[folder/"recording.foz"],\n'
                '    profile=folder/"profile.json", association="")], 1, 1))\n'
                'module["prepare"]("42", dict(os.environ))\n')
            process = subprocess.Popen([sys.executable, str(script)], env=os.environ | env, stderr=subprocess.DEVNULL)
            deadline = time.monotonic() + 10
            while not (result.exists() and result.read_text()) and time.monotonic() < deadline:
                time.sleep(0.05)
            replay = int(result.read_text())
            process.terminate()
            self.assertEqual(process.wait(timeout=10), 143)
            with self.assertRaises(ProcessLookupError):
                os.killpg(replay, 0)

    def test_unsupported_device_recording_is_retired_and_the_launch_continues(self):
        with tempfile.TemporaryDirectory() as home:
            env, _, result = self.replay_fixture(home)
            tool = Path(env['PORTWYN_STEAM_TOOL_ROOT'])
            # Stand-in for the exact replayer: FAIL names its failure per set.
            (tool / 'portwyn-steam-policy').write_text(
                'import os,sys\nfrom pathlib import Path\n'
                'name=Path(sys.argv[4]).parent.name\n'
                'mode=os.environ.get("FAIL_" + name.replace("-", "_"), "")\n'
                'with open(os.environ["RESULT"], "a") as log: log.write(name + "\\n")\n'
                'if mode == "unsupported":\n'
                '    print("PORTWYN_FOSSILIZE_PROFILE_ERROR unsupported-core-feature", file=sys.stderr)\n'
                '    print("Fossilize ERROR: Failed to create Vulkan device, bailing ...", file=sys.stderr)\n'
                '    sys.exit(1)\n'
                'if mode == "crash":\n'
                '    print("Fossilize ERROR: something else", file=sys.stderr)\n'
                '    sys.exit(1)\n')
            store = CACHE['recording_namespace'](env, '42') / 'recordings'
            sets = []
            for name in ('capture-old-device', 'capture-current'):
                directory = store / name
                directory.mkdir(parents=True)
                (directory / 'recording.foz').write_bytes(b'x' * 72)
                (directory / 'profile.json').write_text('{}')
                sets.append(directory)
            jobs = [dict(databases=[d / 'recording.foz'], profile=d / 'profile.json',
                         association='successful-vkCreateDevice') for d in sets]
            scope = CACHE['precompile_leased'].__globals__
            fakes = dict(retained_recordings=lambda *a, **k: ([j for j in jobs if j['profile'].exists()], 2, 2),
                         exact_replayer=lambda env: tool / 'exact', reconcile_device_captures=lambda *a, **k: None)
            stderr = io.StringIO()
            with mock.patch.dict(scope, fakes), contextlib.redirect_stderr(stderr):
                env['FAIL_capture_old_device'] = 'unsupported'
                self.assertIsNone(CACHE['precompile']('42', env))
                self.assertFalse(sets[0].exists())
                self.assertTrue(sets[1].exists())
                self.assertEqual(result.read_text().split(), ['capture-old-device', 'capture-current'])
                self.assertIn('PORTWYN_SHADER_RECORDING:retired=unsupported-device-profile:'
                              'reason=unsupported-core-feature:set=capture-old-device:launch-continues',
                              stderr.getvalue())
                # The replayer's own log still reaches the game log.
                self.assertIn('Failed to create Vulkan device', stderr.getvalue())
                self.assertIn('unsupported-sets=1:launching-with-partial-cache', stderr.getvalue())
                self.assertNotIn('replay-returned-success', stderr.getvalue())
                # A replay that stops early keeps its set; the game launches
                # with the partial cache and later sets are not replayed.
                result.unlink()
                sets[0].mkdir()
                (sets[0] / 'recording.foz').write_bytes(b'x' * 72)
                (sets[0] / 'profile.json').write_text('{}')
                env.pop('FAIL_capture_old_device')
                env['FAIL_capture_old_device'] = 'crash'
                stderr.truncate(0)
                self.assertIsNone(CACHE['precompile']('42', env))
                self.assertTrue(sets[0].exists())
                self.assertTrue(sets[1].exists())
                self.assertEqual(result.read_text().split(), ['capture-old-device'])
                self.assertIn('PORTWYN_SHADER_PRECOMPILE:replay-failed:exit=1:replay-set=1/2:'
                              'launching-with-partial-cache', stderr.getvalue())
                self.assertNotIn('replay-returned-success', stderr.getvalue())
                # A set outside the store is never removed.
                outside = Path(home) / 'capture-elsewhere'
                outside.mkdir()
                with self.assertRaisesRegex(ValueError, 'outside the recording store'):
                    CACHE['retire_unsupported_recording'](dict(profile=outside / 'profile.json'), '42',
                                                         env | dict(PORTWYN_SHADER_CACHE_ROOT=str(store.parent)),
                                                         'unsupported-core-feature')
                self.assertTrue(outside.exists())

    def test_precompile_reports_missing_downloads_without_claiming_coverage(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            replayer = root / 'steamrtarm64/fossilize_replay'
            replayer.parent.mkdir(); replayer.touch(); replayer.chmod(0o755)
            env = self.env(home) | dict(STEAM_COMPAT_CLIENT_INSTALL_PATH=home,
                                       PORTWYN_SHADER_PRECOMPILE='available')
            with contextlib.redirect_stderr(io.StringIO()) as log:
                CACHE['precompile']('42', env)
            self.assertIn('databases=0:downloaded=0', log.getvalue())
            self.assertIn('no-available-databases:first-use-compilation-remains', log.getvalue())


if __name__ == '__main__':
    unittest.main()
