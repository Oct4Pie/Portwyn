"""Environment composition and bounded pipes; no Wine, games or guest required."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
import contextlib
import io
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
from types import SimpleNamespace
import threading
import errno

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / 'guest/runtime/portwyn-game-diagnostics'
D = runpy.run_path(str(SCRIPT))


def _pe(machine, sections, overlay=b''):
    """A minimal PE header with the given machine and section names."""
    head = bytearray(0x400)
    head[:2] = b'MZ'
    head[0x3c:0x40] = (0x80).to_bytes(4, 'little')
    head[0x80:0x84] = b'PE\0\0'
    head[0x84:0x86] = machine.to_bytes(2, 'little')
    head[0x86:0x88] = len(sections).to_bytes(2, 'little')
    head[0x94:0x96] = (0xe0).to_bytes(2, 'little')
    head[0x98:0x9a] = (0x10b if machine == 0x14c else 0x20b).to_bytes(2, 'little')
    head[0xd4:0xd8] = (0x200).to_bytes(4, 'little')
    for index, name in enumerate(sections):
        offset = 0x98 + 0xe0 + 40 * index
        head[offset:offset + len(name)] = name
        head[offset + 16:offset + 20] = (0x200).to_bytes(4, 'little')
        head[offset + 20:offset + 24] = (0x200).to_bytes(4, 'little')
    return bytes(head) + overlay


class HeroicVideoTests(unittest.TestCase):
    def test_only_the_gog_game_gets_a_non_overwriting_version_default(self):
        with tempfile.TemporaryDirectory() as root:
            env = dict(WINEPREFIX=root, PORTWYN_HEROIC='1', PORTWYN_ROUTE_TITLE_ID='gog-2016844216')
            reg = Path(root, 'user.reg')
            reg.write_text('WINE REGISTRY Version 2\n')
            temp = Path(root, 'drive_c/windows/temp')
            temp.mkdir(parents=True)
            configure = D['configure_heroic_video']

            def setup(args, **kwargs):
                self.assertEqual(kwargs['env'], env)
                self.assertIn('InstallHinfSection', args[2])
                inf = temp / args[-1].rsplit('\\', 1)[-1]
                self.assertIn(r'HKCU,Software\Wine\AppDefaults\cayne.exe,Version,0x00000002,"win7"',
                              inf.read_text())

            with patch.object(subprocess, 'run', side_effect=setup) as run:
                configure('wine', dict(env, PORTWYN_HEROIC='0'), 'cayne.exe')
                configure('wine', dict(env, PORTWYN_ROUTE_TITLE_ID='gog-1'), 'cayne.exe')
                configure('wine', env, 'setup.exe')
                run.assert_not_called()
                configure('wine', env, r'C:\Games\CAYNE.exe')
                self.assertEqual(list(temp.iterdir()), [])
                reg.write_text('[Software\\\\Wine\\\\AppDefaults\\\\CAYNE.exe] 1234\n"Version"="win10"\n')
                configure('wine', env, '/games/cayne.exe')
                run.assert_called_once()


class X87PrecisionTests(unittest.TestCase):
    def check(self, data, expected):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'program.exe'
            path.write_bytes(data)
            self.assertEqual(D['fex_image_profile'](path), expected)

    def test_32_bit_delphi_programs_get_full_precision(self):
        # Inno Setup 6 (Delphi 10) and older Delphi/C++Builder layouts.
        self.check(_pe(0x14c, [b'.text', b'.itext', b'.data', b'.idata']), 'borland')
        self.check(_pe(0x14c, [b'CODE', b'DATA', b'BSS', b'.idata']), 'borland')

    def test_securom_markers_require_a_valid_x86_pe(self):
        for marker in (b'.securom', b'.dsstext'):
            with self.subTest(marker=marker):
                image = _pe(0x14c, [b'.text', marker])
                self.check(image, 'securom')
                self.check(image[:0x1ac], None)
                self.check(_pe(0x8664, [marker]), None)
        self.check(_pe(0x14c, [b'.text'], b'AddD\x03'), 'securom')
        self.check(_pe(0x14c, [b'.text'], b'data AddD\x03'), None)
        self.check(_pe(0x14c, [b'.cms_t', b'.cms_d']), None)  # SecuROM 1–4

    def test_other_programs_keep_reduced_precision(self):
        self.check(_pe(0x14c, [b'.text', b'.rdata', b'.data', b'.rsrc']), None)
        # 64-bit Delphi copies with SSE.
        self.check(_pe(0x8664, [b'.text', b'.itext', b'.data']), None)
        self.check(b'not a program', None)

    def test_a_missing_program_keeps_reduced_precision(self):
        self.assertIsNone(D['fex_image_profile']('/nonexistent/program.exe'))

    def test_afp_trial_is_opt_in_and_only_for_x64_executables(self):
        with tempfile.TemporaryDirectory() as directory:
            exe = Path(directory) / 'Game.exe'
            x64 = _pe(0x8664, [b'.text'])
            dll = bytearray(x64)
            dll[0x97] |= 0x20
            for data, expected in ((x64, 'disableafp'), (dll, None), (x64[:160], None),
                                   (_pe(0xaa64, [b'.text']), None), (_pe(0x14c, [b'.text']), None)):
                exe.write_bytes(data)
                self.assertIsNone(D['fex_image_profile'](exe))
                self.assertEqual(D['fex_image_profile'](exe, disable_afp=True), expected)

    def test_afp_trial_leaves_prefix_and_other_images_alone(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            exe = root / 'Game.exe'
            exe.write_bytes(_pe(0x8664, [b'.text']))
            config = root / 'original.json'
            original = {'Config': {'SilentLog': '1'}, 'AppOverrides': {
                'Game*': {'Multiblock': '0'}, '*': {'TSOEnabled': '1'}}}
            config.write_text(D['json'].dumps(original))

            class Session:
                env = dict(FEX_APP_CONFIG=str(config), PORTWYN_FEX_DISABLE_AFP='1')

                def run_proc(self, argv, local_env=None):
                    self.path = Path((local_env or self.env)['FEX_APP_CONFIG'])
                    self.config = D['json'].loads(self.path.read_text())
                    return 0

            D['install_session_records'](Session, record_games=False)
            session = Session()
            with patch.object(sys, 'argv', ['proton', 'run', str(exe)]), contextlib.redirect_stderr(io.StringIO()):
                session.run_proc(['wineserver', '-w'])
                self.assertEqual(session.path, config)
                session.run_proc(['wine', 'steam.exe', str(exe)])
            profiles = session.config['AppOverrides']
            self.assertEqual(list(profiles), ['Game.exe', 'Game*', '*'])
            self.assertEqual(profiles.pop('Game.exe'), {'Multiblock': '0', 'HostFeatures': 'disableafp'})
            self.assertEqual(session.config, original)
            self.assertFalse(session.path.exists())
            self.assertEqual(D['json'].loads(config.read_text()), original)
            make = D['fex_image_environment']
            for settings in ({'Config': {'HostFeatures': 'disableavx'}},
                             {'AppOverrides': {'*': {'HostFeatures': 'enableafp'}}}):
                config.write_text(D['json'].dumps(settings))
                with self.assertRaises(ValueError):
                    make(session.env, exe, root, 'disableafp')
            with self.assertRaises(ValueError):
                make({'FEX_HOSTFEATURES': 'enableafp'}, exe, root, 'disableafp')

    def test_both_proton_paths_scope_the_fex_settings_to_the_detected_image(self):
        for verb, wrapper in (('run', ['steam.exe']), ('runinprefix', [])):
            with self.subTest(verb=verb), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                exe = root / 'Game.exe'
                exe.write_bytes(_pe(0x14c, [b'.securom']))
                config = root / 'original.json'
                original = {'Config': {'TSOEnabled': '0'},
                            'AppOverrides': {'Game*': {'Multiblock': '0'}, 'helper.exe': {}}}
                config.write_text(D['json'].dumps(original))
                env = dict(FEX_APP_CONFIG=str(config), FEX_JITFEATURES='4', FEX_X87REDUCEDPRECISION='1')

                class FakeSession:
                    def run_proc(self, argv, local_env=None):
                        self.child = local_env or self.env
                        path = Path(self.child['FEX_APP_CONFIG'])
                        self.config = D['json'].loads(path.read_text())
                        return 0

                session = FakeSession()
                session.env = dict(env)
                D['install_session_records'](FakeSession, record_games=False)
                with patch.object(sys, 'argv', ['proton', verb, str(exe)]), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(session.run_proc(['wineserver', '-w']), 0)
                    self.assertEqual(session.child, env)
                    self.assertEqual(session.run_proc(['wine', *wrapper, str(exe)]), 0)
                self.assertEqual(session.config['Config'], {'TSOEnabled': '0',
                    'JITFeatures': '', 'X87ReducedPrecision': '1'})
                profiles = session.config['AppOverrides']
                self.assertEqual(next(iter(profiles)), exe.name)
                self.assertEqual(profiles[exe.name], {'JITFeatures': 'enablex87fip',
                    'X87ReducedPrecision': '0', 'Multiblock': '0'})
                self.assertEqual(profiles['helper.exe'], {'JITFeatures': '', 'X87ReducedPrecision': '1'})
                self.assertNotIn('FEX_JITFEATURES', session.child)
                self.assertFalse(Path(session.child['FEX_APP_CONFIG']).exists())
                self.assertEqual(session.env, env)
                self.assertEqual(D['json'].loads(config.read_text()), original)

    def test_named_jit_features_survive_the_merge(self):
        with tempfile.TemporaryDirectory() as directory:
            for features in ('anotherfeature', 'anotherfeature,enablex87fip'):
                env = D['fex_image_environment']({'FEX_JITFEATURES': features}, 'Game.exe', Path(directory), 'securom')
                config = D['json'].loads(Path(env['FEX_APP_CONFIG']).read_text())
                self.assertEqual(config['AppOverrides']['Game.exe']['JITFeatures'], 'anotherfeature,enablex87fip')


class GameDiagnosticsTests(unittest.TestCase):
    def test_late_securom_failure_requires_the_detected_image_and_same_thread(self):
        for marked, tid, expected in ((True, '0174', 'securom-startup'),
                                      (False, '0174', None), (True, '013c', None)):
            with self.subTest(marked=marked, tid=tid), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                log = D['CappedLog'](root / 'log', limit=4096)
                game = D['GameSessionRecord']({'SteamAppId': '7710'}, 'BioShock.exe', root)
                game.securom = marked
                game.output_log = log
                log.stream.write('x' * 8192 + '\n')
                log.stream.write('wine: Unhandled page fault on read access to 00000000 at address '
                                 '114ED57E (thread 0174), starting debugger...\n')
                log.stream.write('0174:err:seh:start_debugger Couldn\'t start debugger\n')
                log.stream.write(f'123.456:0170:{tid}:err:seh:NtRaiseException Exception frame is not '
                                 'in stack limits => unable to dispatch exception.\n')
                log.stream.write('x' * 24000 + '\n')
                log.close()
                with patch('subprocess.Popen') as notice:
                    game.finish(139, {})
                    self.assertEqual(game.record.get('known_refusal'), expected)
                    if expected:
                        self.assertEqual(notice.call_args.args[0][2], 'SecuROM Couldn’t Start the Game')

    def test_custom_protection_dialog_requires_failed_startup_of_this_image(self):
        for marked, status, rendered, stale, expected in (
            (True, 58, False, False, 'securom-startup'),
            (False, 58, False, False, None),
            (True, 0, False, False, None),
            (True, 58, True, False, None),
            (True, 58, False, True, None),
        ):
            with self.subTest(marked=marked, status=status, rendered=rendered, stale=stale), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                log = D['CappedLog'](root / 'log', limit=4096)
                game = D['GameSessionRecord']({'SteamAppId': '7710'}, 'BioShock.exe', root)
                game.securom = marked
                game.output_log = log
                if marked:
                    log.protection_result = threading.Event()
                log.track_output(rb'0184:trace:loaddll:build_module Loaded L"C:\\Temp\\drm_dia')
                log.track_output(b'logs.dll" at 10000000: native\n')
                if stale:
                    game.output_start = log.total_bytes
                log.track_output(b'x' * 24000)
                log.close()
                game.record.update(status=status, loaded_graphics=[{}] if rendered else [])
                game.observe_refusal()
                self.assertEqual(game.record.get('known_refusal'), expected)

    def test_protected_launcher_exits_before_child_opens_dialog(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = D['CappedLog'](root / 'log', limit=4096)
            game = D['GameSessionRecord']({'SteamAppId': '7710'}, 'BioShock.exe', root)
            game.securom = True
            game.output_log = log
            log.protection_result = threading.Event()

            def child_output(timeout):
                log.track_output(rb'0184:trace:loaddll:build_module Loaded '
                                 rb'L"C:\\Temp\\drm_dialogs.dll" at 10000000: native')
                return log.protection_result.is_set()

            try:
                with patch.object(log.protection_result, 'wait', side_effect=child_output), \
                        patch('subprocess.Popen') as notice:
                    game.finish(58, {})
                    self.assertTrue(log.protection_result.is_set())
                    self.assertEqual(game.record.get('known_refusal'), 'securom-startup')
                    self.assertEqual(notice.call_args.args[0][2], 'SecuROM Couldn’t Start the Game')
            finally:
                log.close()

    def test_known_refusals_survive_the_log_cap_and_replace_crash_notice(self):
        for message, expected in (
            ('A required security module cannot be activated (8016).', 'securom'),
            (r'A required security module cannot be activated.\r\nThis program cannot be executed (8016).', 'securom'),
            ('Activation limit has been reached.', 'activation'),
            ('No license', 'activation'),
            ('D3D device creation failed.', None),
        ):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                log = D['CappedLog'](root / 'log', limit=4096)
                game = D['GameSessionRecord']({'SteamAppId': '7710'}, 'BioShock.exe', root)
                game.output_log = log
                log.stream.write('x' * 8192 + '\n')
                log.stream.write(f'00a4:trace:msgbox:MSGBOX_OnInit L"{message}"\n')
                log.stream.write('x' * 24000 + '\n')
                log.close()
                with patch('subprocess.Popen') as notice:
                    game.finish(139, {})
                    saved = D['json'].loads(game.path.read_text())
                    self.assertEqual(saved.get('known_refusal'), expected)
                    self.assertEqual(game.crash_published, expected is None)
                    self.assertEqual(notice.call_count, int(expected is not None))
                    if expected:
                        game.publish_exit_notice({})
                        notice.assert_called_once()

    def test_steam_refusal_uses_native_observer_and_never_a_route_notice(self):
        with tempfile.TemporaryDirectory() as directory:
            share = Path(directory)
            env = dict(SteamAppId='7710', DISPLAY=':0')
            env.update(D['route_notification_environment']('waitforexitandrun', 'BioShock.exe', env))
            self.assertTrue(D['publish_route_notification'](env, share, refusal='securom'))
            monitor = D['RouteNotificationMonitor'](share, env=env, since_ns=0)
            with patch('subprocess.Popen') as launch:
                self.assertEqual(monitor.poll(), 1)
                self.assertEqual(launch.call_args.args[0][2], 'SecuROM Couldn’t Start the Game')
                self.assertEqual(monitor.poll(), 0)
                launch.assert_called_once()

    def test_heroic_retry_and_wine_window_use_the_canonical_title(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = dict(PORTWYN_HEROIC='1', HEROIC_APP_SOURCE='gog', HEROIC_APP_NAME='1207658695',
                       PORTWYN_ROUTE_TITLE_ID='gog-1207658695', DISPLAY=':0', SteamAppId='0',
                       SteamGameId='0', STEAM_COMPAT_APP_ID='0')
            program = '/Games/Beneath a Steel Sky/scummvm.exe'
            args = ['/opt/portwyn/proton/files/bin-arm64/wine', program, '-c', '../beneath.ini', 'beneath']
            notice = D['route_notification_environment']('waitforexitandrun', program, env)
            self.assertEqual(notice['PORTWYN_STEAM_ROUTE_NOTICE_APPID'], 'gog-1207658695')
            request = root / 'retry'
            request.write_text('{"version":2,"title_id":"gog-1207658695","created":100,"nonce":"test"}')
            self.assertFalse(D['claim_diagnostics_retry'](
                dict(env, PORTWYN_ROUTE_TITLE_ID='gog-1'), request, root, now=lambda: 100, program=program))
            self.assertTrue(D['claim_diagnostics_retry'](env, request, root, now=lambda: 100, program=program))
            self.assertFalse(D['claim_diagnostics_retry'](env, request, root, now=lambda: 101, program=program))
            env['PORTWYN_GAME_WINDOW_CLASS'] = D['title_key']()['window_class'](env['PORTWYN_ROUTE_TITLE_ID'])

            class FakeSession:
                def run_proc(self, argv, local_env=None):
                    self.child = (argv, local_env)
                    return 1

            session = FakeSession()
            session.env = env
            D['install_session_records'](FakeSession)
            with patch.object(sys, 'argv', ['portwyn-proton-steam', 'run', program, *args[2:]]):
                self.assertEqual(session.run_proc(args), 1)
            self.assertEqual(session.child[0], args)
            self.assertEqual(session.child[1]['PORTWYN_GAME_WINDOW_CLASS'], env['PORTWYN_GAME_WINDOW_CLASS'])
            self.assertEqual({'SteamAppId', 'SteamGameId', 'STEAM_COMPAT_APP_ID'} & set(session.child[1]), set())
            self.assertEqual(session.env['SteamAppId'], '0')

    def test_route_notices_reach_stderr_share_and_later_proton_log(self):
        with tempfile.TemporaryDirectory() as directory:
            share = Path(directory)
            env = {'SteamAppId': '230410', 'PROTON_LOG_DIR': directory}
            message = 'PORTWYN_GRAPHICS_ROUTE_DISABLED:d3d10:requested=dxvk-kosmickrisp:actual=disabled:reason=neptune-has-no-d3d10-transport'
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                D['route_notice'](message, env, share)
            self.assertIn(message, stderr.getvalue())
            self.assertIn('appid=230410 '+message, (share / 'graphics-routes.log').read_text())
            session = type('Session', (), {'env': env})()
            session_type = type(session)
            logs = D['install_logging'](session_type)
            with patch.dict(os.environ, {'SteamAppId': '230410'}):
                session.setup_logging(append_forever=False)
            logs[0].close()
            self.assertIn(message, (share / 'steam-230410.log').read_text())
            with contextlib.redirect_stderr(io.StringIO()):
                for _ in range(12):
                    D['route_notice']('PORTWYN_ROUTE_TEST:'+('x'*8000), env, share)
            self.assertLessEqual((share / 'graphics-routes.log').stat().st_size, D['ROUTE_BYTES'])

    def test_minimal_explicit_log_and_verbose_diagnostic_composition(self):
        for route in ('d3d11,dxgi=n;nptunix=b;d3d10core=', 'd3d11,dxgi=b', 'd3d9=n;dxgi=n'):
            for diagnostic in ('0', '1'):
                for log in ('0', '1', '+fex', '-fex'):
                    with self.subTest(route=route, diagnostic=diagnostic, log=log):
                        env = dict(WINEDLLOVERRIDES=route + ';winedbg.exe=d',
                                   PORTWYN_CRASH_DIAGNOSTICS=diagnostic, PROTON_LOG=log)
                        result = D['environment'](env, Path('/MacLogs'))
                        mode = 'b' if diagnostic == '1' else 'd'
                        self.assertEqual(result['WINEDLLOVERRIDES'], route + ';winedbg.exe=' + mode)
                        if diagnostic == '1' or log != '0':
                            self.assertEqual(result['PROTON_LOG_DIR'], '/MacLogs/proton')
                        else:
                            self.assertNotIn('PROTON_LOG_DIR', result)
                        if log == '+fex' and diagnostic == '1':
                            self.assertEqual(result['PROTON_LOG'], '+fex')
        self.assertEqual(D['environment']({'PROTON_LOG': '1', 'PROTON_LOG_DIR': '/explicit'})['PROTON_LOG_DIR'], '/explicit')

    def proton_levels(self, env):
        """The levels a game gets: ours, then what Proton's init_session fills in."""
        env = dict(env)
        env.update(D['log_environment'](env))
        if env.get('PROTON_LOG', '0') != '0':
            env.setdefault('WINEDEBUG', '+timestamp,+pid,+tid,+seh,+unwind,+threadname,+debugstr,+loaddll,+mscoree')
            env.setdefault('DXVK_LOG_LEVEL', 'info')
            env.setdefault('DXVK_NVAPI_LOG_LEVEL', 'info')
            env.setdefault('VKD3D_DEBUG', 'warn')
            env.setdefault('VKD3D_SHADER_DEBUG', 'fixme')
            env.setdefault('WINE_MONO_TRACE', 'E:System.NotImplementedException')
        return env

    def test_one_function_sets_every_log_level(self):
        normal = dict(PROTON_LOG='-fex', WINEDEBUG='fixme-all', DXVK_LOG_LEVEL='warn',
                      DXVK_NVAPI_LOG_LEVEL='none', VKD3D_DEBUG='err', VKD3D_SHADER_DEBUG='err',
                      WINE_MONO_TRACE='')
        detailed = dict(normal, WINEDEBUG=D['DETAILED_WINE'], DXVK_LOG_LEVEL='info')
        crash = dict(PORTWYN_CRASH_DIAGNOSTICS='1')
        for before, level, expected in (
                ({}, 'normal', normal),
                (dict(PROTON_LOG='0'), 'normal', normal),
                (dict(PROTON_LOG='-fex'), 'normal', normal),
                (dict(crash, PROTON_LOG='-fex'), 'detailed', detailed),
                (crash, 'detailed', detailed),
                # One game's own "off" wins over the setting for every app.
                (dict(crash, PROTON_LOG='0'), 'normal', normal),
                (dict(PROTON_LOG='1'), 'custom', dict(PROTON_LOG='1', VKD3D_DEBUG='warn')),
                (dict(WINEDEBUG='+d3d', VKD3D_DEBUG='trace', DXVK_LOG_LEVEL='none'), 'normal',
                 dict(normal, WINEDEBUG='+d3d,fixme-all', VKD3D_DEBUG='trace', DXVK_LOG_LEVEL='none')),
                (dict(WINEDEBUG='-all'), 'normal', dict(normal, WINEDEBUG='-all')),
                (dict(WINEDEBUG='+fixme'), 'normal', dict(normal, WINEDEBUG='+fixme'))):
            with self.subTest(before=before):
                self.assertEqual(D['log_level'](before), level)
                after = self.proton_levels(before)
                self.assertEqual(after, {**after, **expected})
                self.assertNotIn('debugstr', after['WINEDEBUG'] if level != 'custom' else '')

    def test_log_levels_command_prints_the_same_values(self):
        env = dict(PATH=os.environ['PATH'], PORTWYN_CRASH_DIAGNOSTICS='1')
        result = subprocess.run([sys.executable, '-I', str(SCRIPT), 'log-levels'], env=env,
                                capture_output=True, text=True, check=True)
        self.assertEqual(result.stdout, ''.join(f'export {key}={shlex.quote(value)}\n'
                                                for key, value in D['log_environment'](env).items()))

    def test_fex_counters_are_off_unless_asked_for(self):
        self.assertEqual(D['environment']({})['FEX_PROFILESTATS'], '0')
        self.assertNotIn('FEX_PROFILESTATS', D['environment'](dict(FEX_PROFILESTATS='1')))

    def test_a_full_size_log_never_takes_the_crash_copy_space(self):
        with tempfile.TemporaryDirectory() as directory:
            share = Path(directory)
            for index in range(15):
                with (share / f'game-{index}.log').open('wb') as stream:
                    stream.truncate(16 * 1024 * 1024)
            crash = share / 'windows-crashes/one'
            crash.mkdir(parents=True)
            (crash / 'crash.dmp').write_bytes(b'x')
            self.assertFalse(D['diagnostics_room'](share, incoming=D['LOG_BYTES'], prune=False))
            self.assertTrue((crash / 'crash.dmp').exists())
            (share / 'game-0.log').unlink()
            (share / 'game-1.log').unlink()
            self.assertTrue(D['diagnostics_room'](share, incoming=D['LOG_BYTES'], prune=False))

    def test_fex_fault_logging_is_silenced_unless_this_launch_asks(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / 'proton-fex-config.json'
            stale = '{"Config": {"SilentLog": "0"}, "ThunksDB": {}}'
            for log, diagnostic, silent in (('0', '0', True), ('-fex', '0', True), ('0', '1', True),
                                            ('1', '0', False), ('+fex', '1', False)):
                with self.subTest(log=log, diagnostic=diagnostic):
                    config.write_text(stale)
                    env = dict(STEAM_COMPAT_DATA_PATH=directory, PROTON_LOG=log,
                               PORTWYN_CRASH_DIAGNOSTICS=diagnostic)
                    result = D['environment'](env, Path('/MacLogs'))
                    self.assertEqual(result.get('FEX_SILENTLOG') == '1', silent)
                    saved = D['json'].loads(config.read_text())
                    self.assertEqual(saved['Config']['SilentLog'], '1' if silent else '0')
                    self.assertEqual(saved['ThunksDB'], {})
            config.write_text('not json')
            D['environment'](dict(STEAM_COMPAT_DATA_PATH=directory), Path('/MacLogs'))
            self.assertEqual(config.read_text(), 'not json')

    def test_pipe_drains_after_cap_without_limiting_the_child(self):
        with tempfile.TemporaryDirectory() as directory:
            log = D['CappedLog'](Path(directory) / 'log', limit=4096)
            child = subprocess.run([sys.executable, '-c', 'import os; os.write(1, b"x" * 1000000); print("done")'],
                                   stdout=log.stream, timeout=30)
            log.close()
            self.assertEqual(child.returncode, 0)
            self.assertEqual(log.path.stat().st_size, 4096)
            self.assertIn(b'PORTWYN_PROTON_LOG_CAPPED', log.path.read_bytes())

    def test_failed_log_releases_lock_while_discarding_more_child_output(self):
        # Separate opens of one file have independent flock ownership. A failed
        # writer must not keep that lock while it drains a still-running game.
        for operation in ('write', 'flush'):
            with self.subTest(operation=operation), tempfile.TemporaryDirectory() as directory:
                failed = threading.Event()
                first = D['CappedLog'](Path(directory) / 'log')
                output = first.output

                class FullOutput:
                    def fileno(self):
                        return output.fileno()

                    def write(self, block):
                        if operation == 'write':
                            failed.set()
                            raise OSError(errno.ENOSPC, 'diagnostic quota full')
                        return output.write(block)

                    def flush(self):
                        failed.set()
                        raise OSError(errno.ENOSPC, 'diagnostic quota full')

                    def close(self):
                        output.close()

                first.output = FullOutput()
                second = None
                try:
                    first.stream.write('first output\n')
                    first.stream.flush()
                    self.assertTrue(failed.wait(2))
                    second = D['CappedLog'](first.path)
                    child = subprocess.run([sys.executable, '-c',
                        'import os; os.write(1, b"x" * 1000000)'],
                        stdout=second.stream, timeout=30)
                    self.assertEqual(child.returncode, 0)
                    # The original game can continue emitting after the error.
                    child = subprocess.run([sys.executable, '-c',
                        'import os; os.write(1, b"x" * 1000000)'],
                        stdout=first.stream, timeout=30)
                    self.assertEqual(child.returncode, 0)
                finally:
                    first.close()
                    if second:
                        second.close()

    def test_only_this_prefix_debugger_gets_a_limit_and_timeout(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            for pid, name, prefix in [(12, 'winedbg.exe', '/game/pfx'), (13, 'game.exe', '/game/pfx'), (14, 'winedbg.exe', '/other/pfx')]:
                process = proc / str(pid)
                process.mkdir()
                (process / 'comm').write_text(name)
                (process / 'environ').write_bytes(('WINEPREFIX=' + prefix).encode() + b'\0')
            watch = D['CrashWatch'].__new__(D['CrashWatch'])
            watch.env, watch.proc, watch.started, watch.seen = {'STEAM_COMPAT_DATA_PATH': '/game'}, proc, {}, {}
            with patch('resource.prlimit', create=True) as limit, patch('subprocess.run') as run:
                self.assertEqual(watch.poll(1), {12})
                self.assertEqual(limit.call_args.args[0], 12)
                self.assertFalse(run.called)
                watch.poll(32)
                self.assertEqual(run.call_count, 1)
                self.assertEqual(run.call_args.kwargs['env']['WINEPREFIX'], '/game/pfx')
                limit.side_effect = PermissionError('stricter pre-existing limit')
                watch.poll(63)
                self.assertEqual(run.call_count, 2)

    def test_crash_watch_reads_only_young_processes_once_a_second(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            def process(pid, name):
                (proc / str(pid)).mkdir(exist_ok=True)
                (proc / str(pid) / 'comm').write_text(name)
                (proc / str(pid) / 'environ').write_bytes(b'WINEPREFIX=/game/pfx\0')
            process(13, 'game.exe')
            watch = D['CrashWatch'].__new__(D['CrashWatch'])
            watch.env, watch.proc, watch.started, watch.seen = {'STEAM_COMPAT_DATA_PATH': '/game'}, proc, {}, {}
            with patch('resource.prlimit', create=True):
                self.assertEqual(watch.poll(1), set())
                process(14, 'wine')
                self.assertEqual(watch.poll(12), set())
                process(13, 'winedbg.exe')  # Too old to be read again.
                process(14, 'winedbg.exe')
                self.assertEqual(watch.poll(13), {14})
                self.assertEqual(watch.poll(30), {14})
                (proc / '13').rename(proc / 'gone')
                watch.poll(31)
                (proc / 'gone').rename(proc / '13')  # The number is used again.
                self.assertEqual(watch.poll(32), {13, 14})
            waits = []
            watch.stop = SimpleNamespace(wait=lambda seconds: waits.append(seconds) or True)
            watch.watch()
            self.assertEqual(waits, [1])

    def test_prefix_configuration_has_both_views_and_no_dialog(self):
        calls = []
        environments = []
        def record(args, **kwargs):
            calls.append(args)
            environments.append(kwargs['env'])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch = root / 'scratch'
            scratch.mkdir()
            with patch('subprocess.run', side_effect=record), \
                 patch('os.path.ismount', return_value=True), \
                 patch('os.statvfs', return_value=SimpleNamespace(f_blocks=D['DUMP_BYTES'], f_frsize=1)):
                D['configure_prefix']('/wine', {'PORTWYN_CRASH_DIAGNOSTICS': '0'})
                self.assertFalse(calls)
                D['configure_prefix']('/wine', {'PORTWYN_CRASH_DIAGNOSTICS': '1', 'STEAM_COMPAT_DATA_PATH': str(root)}, scratch=scratch)
                self.assertTrue(all(env['WINEPREFIX'] == str(root / 'pfx') for env in environments))
                self.assertTrue(all(env['WINESERVER'] == '/wineserver' for env in environments))
                supplied = {'PORTWYN_CRASH_DIAGNOSTICS': '1', 'STEAM_COMPAT_DATA_PATH': str(root),
                            'WINEPREFIX': '/session/pfx', 'WINESERVER': '/session/wineserver'}
                D['configure_prefix']('/wine', supplied, scratch=scratch)
                self.assertEqual(environments[-1], supplied)
            work = Path((root / 'portwyn-crash-workdir').read_text())
            commands = (work / 'commands.txt').read_text()
            self.assertIn('info reg\nbt\ndisas', commands)
            path = 'Z:' + str(work / 'game.mdmp').replace('/', '\\')
            self.assertIn('minidump "' + path.replace('\\', '\\\\') + '"\n', commands)
            command_path = 'Z:' + str(work / 'commands.txt').replace('/', '\\')
            for arch, system in (('32', 'sysnative'), ('64', 'system32')):
                debugger = rf'C:\windows\{system}\winedbg.exe --file "{command_path}" %ld %ld'
                writes = [call for call in calls if f'/reg:{arch}' in call and 'Debugger' in call]
                self.assertEqual(len(writes), 2)
                self.assertIn(debugger, writes[-1])
            self.assertTrue(commands.endswith('kill\nquit\n'))
        self.assertEqual(len(calls), 12)
        self.assertEqual(sum('/reg:32' in call for call in calls), 6)
        self.assertTrue(any('ShowCrashDialog' in call and '0' in call for call in calls))

    def test_dump_publication_has_byte_and_record_caps(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch = root / 'scratch'
            scratch.mkdir()
            watch = D['CrashWatch'].__new__(D['CrashWatch'])
            watch.env, watch.root = {'STEAM_COMPAT_DATA_PATH': str(root)}, root / 'Mac'
            watch.stop = threading.Event()
            watch.worker = SimpleNamespace(join=lambda **kwargs: None)
            watch.poll = lambda now: set()
            with patch.dict(watch.close.__globals__, {'SCRATCH': scratch, 'DUMP_BYTES': 32}):
                for index in range(6):
                    source = scratch / f'crash-{index}'
                    source.mkdir()
                    (source / 'game.mdmp').write_bytes(b'x' * 64)
                    (root / 'portwyn-crash-workdir').write_text(str(source))
                    watch.close()
                    self.assertFalse(source.exists())
            records = list(watch.root.glob('crash-*'))
            self.assertEqual(len(records), D['RECORDS'])
            self.assertTrue(all((record / 'game.mdmp').stat().st_size == 32 for record in records))

    def test_valve_entry_point_keeps_verb_and_exit_code(self):
        with tempfile.TemporaryDirectory() as directory:
            proton = Path(directory) / 'proton'
            proton.write_text('import sys\nclass Session: pass\nif __name__ == "__main__":\n'
                              ' assert sys.argv[1:] == ["runinprefix", "test.exe"]\n raise SystemExit(7)\n')
            result = subprocess.run([sys.executable, str(SCRIPT), 'proton', str(proton), 'runinprefix', 'test.exe'],
                                    capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 7, result.stderr)


if __name__ == '__main__':
    unittest.main()
