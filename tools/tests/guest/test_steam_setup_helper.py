"""Steam's setup helper runs before a game: it must start, ask nothing, not pass for the game and fail visibly."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()
from tools.tests.guest.test_title_routes import snapshot_v3

ROOT = Path(__file__).resolve().parents[3]
RUNTIME = ROOT / 'guest/runtime'
D = runpy.run_path(str(RUNTIME / 'portwyn-game-diagnostics'))
ROUTES = runpy.run_path(str(RUNTIME / 'portwyn-title-routes'))
APP = '1443440'
TITLE = 'steam-' + APP
HELPER = 'iscriptevaluator.exe'
REJECTED = 'PORTWYN_GRAPHICS_PROFILE_REJECTED:requested=title-config:actual=none:reason=managed-config-invalid'


# What Proton's session gets, printed where Valve's would start Wine.
PROTON = '''import json, os, sys
from pathlib import Path
LIB = Path(__file__).parent / 'files/lib'
class Proton:
    def __init__(self, path): self.wineserver_bin = 'wineserver'; self.wine_bin = 'true'
    def arch_pe_dir(self, family, wow64): return str(LIB / family / ('i386-windows' if wow64 else 'aarch64-windows'))
    def cleanup_legacy_dist(self): pass
    def do_steampipe_fixups(self): pass
    def missing_default_prefix(self): return False
class CompatData:
    def __init__(self, path):
        self.prefix_dir = path + '/pfx/'
        for name in ('system32', 'syswow64'):
            os.makedirs(self.prefix_dir + 'drive_c/windows/' + name, exist_ok=True)
class Session:
    def __init__(self): self.env = dict(os.environ); self.compat_config = set(); self.log_file = None
    def init_wine(self): pass
    def init_session(self, update): self.setup_logging(append_forever=False)
    def start(self):
        print('STARTED=' + json.dumps(dict(argv=sys.argv[1:], app=self.env.get('SteamAppId'),
              game=self.env.get('SteamGameId'), title=self.env.get('PORTWYN_ROUTE_TITLE_ID'))), flush=True)
        return 0
    def run(self): return self.start()
    def run_proc(self, args, local_env=None): return self.start() if args[-1] in sys.argv else 0
def setup_game_dir_drive(): pass
def setup_steam_dir_drive(): pass
'''
# Stands in for the shader cache and the dependency scan: notes who called.
RECORDER = '''#!/usr/bin/env python3
import os, sys
def note(step):
    with open(@LOG@, 'a') as log: log.write(step + '\\n')
def begin_device_capture(env, program): note('record')
def finish_device_capture(capture, status): pass
if __name__ == '__main__':
    if sys.argv[1] == 'launch-environment':
        print('shader_title_id=' + sys.argv[2] + '\\nexport PORTWYN_SHADER_CACHE_ROOT=' + @CACHE@)
    elif sys.argv[1] == 'execute': os.execvp(sys.argv[2], sys.argv[2:])
    elif sys.argv[1] == 'precompile': note('replay')
    else: note('scan' if '--offer' in sys.argv else 'publish' if '--publish' in sys.argv else sys.argv[1])
'''


class Guest:
    """Portwyn's launch scripts on fixture paths, up to Valve's Proton script."""
    def __init__(self, root, failed=None, wait=1):
        self.root, self.tool, self.share = root, root / 'tool', root / 'share'
        self.settings, self.steam = root / 'settings', root / 'Steam'
        for path in (self.tool, self.share, self.settings, self.steam / 'legacycompat', root / 'bin'):
            path.mkdir(parents=True)
        (root / 'cmdline').write_text('portwyn.desktop_profile=opengl-virgl portwyn.vulkan_lane=kosmickrisp\n')
        self.profiles = dict.fromkeys(ROUTES['KEYS'], 'dxvk-kosmickrisp')
        self.profiles.update(PORTWYN_API_D3D12_PROFILE='vkd3d-proton-kosmickrisp',
                             PORTWYN_API_VULKAN_PROFILE='venus-kosmickrisp',
                             PORTWYN_API_OPENGL_PROFILE='')
        (self.settings / 'graphics-title-routes.json').write_text(json.dumps(
            dict(snapshot_v3(self.profiles), failed_routes={TITLE: failed or {}})))
        for name in ('portwyn-steam-policy', 'portwyn-title-routes', 'proton-run', 'graphics-profile-env',
                     'portwyn-pe-apis', 'portwyn-game-diagnostics', 'portwyn-title-key',
                     'portwyn-store-steam', 'portwyn-store-heroic', 'portwyn-proton-steam'):
            text = (RUNTIME / name).read_text()
            for old, new in (('/proc/cmdline', str(root / 'cmdline')),
                             ('/mnt/mac/Shared/PortwynSettings', str(self.settings)),
                             ('/mnt/mac/Shared/PortwynControl', str(self.share)),
                             ('/mnt/mac/Shared/PortwynLogs', str(root / 'logs')),
                             ('/opt/portwyn/proton', str(root / 'proton')),
                             ('os.path.ismount(share.parent)', 'True'),
                             ('os.path.ismount(SHARE.parent)', 'True'),
                             ('wait_seconds=120', f'wait_seconds={wait}'),
                             ("environment['PATH'] = '/usr/local/bin:/usr/bin:/bin'",
                              "environment['PATH'] = " + repr(str(root / 'bin') + os.pathsep + os.environ['PATH']))):
                text = text.replace(old, new)
            if name == 'proton-run':  # A launch without a Steam tool uses the system copies.
                text = text.replace('/usr/local/lib/portwyn', str(self.tool)).replace('/usr/local/bin', str(self.tool))
            (self.tool / name).write_text(text)
            (self.tool / name).chmod(0o755)
        for name in ('steam-runtime-packages.json', 'online-multiplayer.toml'):
            shutil.copyfile(ROOT / 'config' / name, self.tool / name)
        shutil.copyfile(RUNTIME / 'steam-compat/proton', self.tool / 'proton')
        (self.tool / 'proton').chmod(0o755)
        for arch in ('aarch64-windows', 'i386-windows'):
            for folder in ('wine', 'wine/dxvk', 'wine/vkd3d-proton'):
                directory = root / 'proton/files/lib' / folder / arch
                directory.mkdir(parents=True)
                for name in ('d3d8', 'd3d9', 'd3d10', 'd3d10_1', 'd3d10core', 'd3d11', 'dxgi', 'd3d12', 'd3d12core'):
                    (directory / (name + '.dll')).write_text(folder)
        (root / 'proton/proton').write_text(PROTON)
        for name, text in (('readlink', 'import os, sys\nprint(os.path.realpath(sys.argv[-1]))\n'), ('flock', '')):
            (root / 'bin' / name).write_text('#!/usr/bin/env python3\n' + text)
            (root / 'bin' / name).chmod(0o755)
        self.helper = self.steam / 'legacycompat' / HELPER
        self.game = self.steam / 'Game.exe'
        self.helper.touch()
        self.game.touch()

    def run(self, verb, program, *arguments, **extra):
        environment = dict(PATH=str(self.root / 'bin') + os.pathsep + os.environ['PATH'], HOME=str(self.root),
                           STEAM_COMPAT_APP_ID=APP, STEAM_COMPAT_DATA_PATH=str(self.root / 'compatdata' / APP),
                           STEAM_COMPAT_CLIENT_INSTALL_PATH=str(self.steam))
        environment.update(extra)
        result = subprocess.run([str(self.tool / 'proton'), verb, str(program), *arguments],
                                env=environment, capture_output=True, text=True, timeout=60)
        started = [json.loads(line[8:]) for line in result.stdout.splitlines() if line.startswith('STARTED=')]
        return result, started[0] if started else None

    def record_steps(self):
        """Note replays, scans and recordings, with Prepare shaders on."""
        self.steps = self.root / 'steps'
        for name in ('portwyn-shader-cache', 'portwyn-deps'):
            (self.tool / name).write_text(RECORDER.replace('@LOG@', repr(str(self.steps)))
                                          .replace('@CACHE@', repr(str(self.root / 'cache'))))
            (self.tool / name).chmod(0o755)
        snapshot = self.settings / 'graphics-title-routes.json'
        snapshot.write_text(json.dumps(dict(json.loads(snapshot.read_text()),
                                            compilation_defaults=dict(faster_shader_preparation=True))))

    def steps_of(self, *launch, **extra):
        self.steps.write_text('')
        result, started = self.run(*launch, **extra)
        return self.steps.read_text().split(), result, started

    def questions(self):
        return [json.loads(path.read_text()) for path in (self.share / 'route-prompts').glob('*.json')]


GAME_ENVIRONMENT = dict(SteamClientLaunch='1', SteamOverlayGameId=APP, SteamGameId=APP, SteamAppId=APP)


class SteamSetupHelperTests(unittest.TestCase):
    def guest(self, **options):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return Guest(Path(directory.name), **options)

    def test_helper_starts_with_only_the_compat_app_id(self):
        guest = self.guest()
        script = 'legacycompat\\evaluatorscript_' + APP + '.vdf'
        result, started = guest.run('run', guest.helper, script)
        self.assertNotIn('REJECTED', result.stderr)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(started, dict(argv=['run', str(guest.helper), script], app=None, game=None, title=TITLE))

    def test_only_the_game_reaches_proton_as_the_game(self):
        guest = self.guest()
        for name, compat in ((HELPER, APP), ('d3ddriverquery64.exe', APP), ('d3ddriverquery64.exe', ''),
                             ('vc_redist.x64.exe', APP), ('DXSETUP.exe', APP), (HELPER, '')):
            with self.subTest(program=name, compat=compat):
                program = guest.steam / 'legacycompat' / name
                program.touch()
                result, started = guest.run('run', program, STEAM_COMPAT_APP_ID=compat)
                self.assertTrue(started, result.stderr)
                self.assertEqual((started['app'], started['game']), (None, None))
                output = result.stdout + result.stderr
                self.assertIn(f"PORTWYN_STEAM_HELPER_EXIT:program={name}:appid={compat or 'none'}:status=0\n", output)
                self.assertNotIn('GAME_EXIT', output)
        result, started = guest.run('waitforexitandrun', guest.game, **GAME_ENVIRONMENT)
        self.assertEqual((started['app'], started['game']), (APP, APP), result.stderr)
        self.assertIn(f'PORTWYN_STEAM_GAME_EXIT:appid={APP}:status=0\n', result.stdout)
        self.assertNotIn('HELPER_EXIT', result.stdout)

    def test_only_the_game_prepares_records_and_scans(self):
        guest = self.guest()
        guest.record_steps()
        for name in (HELPER, 'd3ddriverquery64.exe', 'vc_redist.x64.exe'):
            with self.subTest(program=name):
                program = guest.steam / 'legacycompat' / name
                program.touch()
                steps, result, started = guest.steps_of('run', program)
                self.assertTrue(started, result.stderr)
                self.assertEqual(steps, [])
        steps, result, started = guest.steps_of('waitforexitandrun', guest.game, **GAME_ENVIRONMENT)
        self.assertTrue(started, result.stderr)
        self.assertEqual(steps, ['replay', 'scan', 'record', 'publish'])

    def test_programs_steam_did_not_start_keep_the_default_app_id(self):
        guest = self.guest()
        for extra in (dict(STEAM_COMPAT_APP_ID='0'), dict(STEAM_COMPAT_APP_ID='')):
            with self.subTest(extra=extra):
                environment = dict(os.environ, PATH=str(guest.root / 'bin') + os.pathsep + os.environ['PATH'],
                                   HOME=str(guest.root),
                                   PORTWYN_DESKTOP_PROFILE='opengl-virgl',
                                   STEAM_COMPAT_DATA_PATH=str(guest.root / 'prefix'),
                                   STEAM_COMPAT_CLIENT_INSTALL_PATH=str(guest.steam), **extra)
                for key in ('SteamAppId', 'SteamGameId', 'PORTWYN_STEAM_TOOL_ROOT'):
                    environment.pop(key, None)
                result = subprocess.run([str(guest.tool / 'proton-run'), '--steam', 'run', str(guest.game)],
                                        env=environment, capture_output=True, text=True, timeout=60)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('"app": "480"', result.stdout)

    def test_a_launch_asks_once_and_its_helpers_never(self):
        failed = dict(D3D11=['dxvk-kosmickrisp'], D3D10=['dxvk-kosmickrisp'], D3D12=['vkd3d-proton-kosmickrisp'])
        guest = self.guest(failed=failed)
        for program in (guest.helper, guest.steam / 'd3ddriverquery64.exe', guest.steam / 'DXSetup.exe'):
            program.touch()
            result, started = guest.run('run', program)
            self.assertTrue(started, result.stderr)
            self.assertEqual(guest.questions(), [], program.name)
        result, started = guest.run('waitforexitandrun', guest.game, **GAME_ENVIRONMENT)
        self.assertTrue(started, result.stderr)
        self.assertEqual([question['api'] for question in guest.questions()], ['d3d12'])
        self.assertEqual(json.loads((guest.share / 'titles' / f'{TITLE}.json').read_text())['name'], 'Game')

    def test_an_answer_from_the_library_reaches_the_game_not_its_helper(self):
        guest = self.guest(failed=dict(D3D11=['dxvk-kosmickrisp'], D3D12=['vkd3d-proton-kosmickrisp']))
        (guest.settings / f'route-once-{TITLE}.json').write_text(json.dumps(
            dict(token='answered', expires=int(time.time()) + 100, profile='dxvk-kosmickrisp', api='D3D11')))
        for verb, program, extra in (('run', guest.helper, {}), ('waitforexitandrun', guest.game, GAME_ENVIRONMENT)):
            result, started = guest.run(verb, program, **extra)
            self.assertTrue(started, result.stderr)
        self.assertEqual(guest.questions(), [])

    def test_one_question_goes_to_an_api_the_program_uses(self):
        gate = ROUTES['failed_route_gate']
        with tempfile.TemporaryDirectory() as directory:
            snapshot = Path(directory) / 'snapshot.json'
            snapshot.write_text(json.dumps(dict(failed_routes={TITLE: dict(D3D9=['a'], D3D11=['b'], D3D12=['c'])})))
            for answer in ('other', '', ROUTES['NoAnswer']('No answer received.')):
                profiles = dict(PORTWYN_API_D3D9_PROFILE='a', PORTWYN_API_D3D11_PROFILE='b', PORTWYN_API_D3D12_PROFILE='c')
                ask = mock.Mock(side_effect=[answer])
                with mock.patch.dict(gate.__globals__, {'request_choice': ask}), contextlib.redirect_stderr(io.StringIO()):
                    gate(profiles, snapshot, TITLE, used={'d3d9'})
                self.assertEqual(ask.call_args.args[3], 'd3d9')
                self.assertEqual(profiles['PORTWYN_API_D3D9_PROFILE'], 'other' if answer == 'other' else 'a')

    def notices(self, guest):
        try:
            return [(row['kind'], row['program']) for row in
                    json.loads((guest.share / 'route-notifications.json').read_text())['notices']]
        except FileNotFoundError:
            return []

    def direct(self, guest, *command, **extra):
        """A program opened from the desktop, and the dialogs it leaves."""
        shown, dialog = guest.root / 'shown', guest.root / 'bin/dialog'
        dialog.write_text(f'#!/bin/sh\nprintf "%s\\n" "$2" >> {shown}\n')
        dialog.chmod(0o755)
        diagnostics = guest.tool / 'portwyn-game-diagnostics'
        diagnostics.write_text(diagnostics.read_text().replace('/usr/local/bin/portwyn-quick-settings', str(dialog)))
        (guest.root / 'uuid').write_text('01234567-89ab-cdef-0123-456789abcdef\n')
        launcher = guest.tool / 'proton-run'
        launcher.write_text(launcher.read_text().replace('/proc/sys/kernel/random/uuid', str(guest.root / 'uuid')))
        environment = dict(os.environ, PATH=str(guest.root / 'bin') + os.pathsep + os.environ['PATH'],
                           HOME=str(guest.root), DISPLAY=':fixture', XDG_RUNTIME_DIR=str(guest.root),
                           PORTWYN_DESKTOP_PROFILE='opengl-virgl', STEAM_COMPAT_DATA_PATH=str(guest.root / 'prefix'),
                           STEAM_COMPAT_CLIENT_INSTALL_PATH=str(guest.steam), **extra)
        for key in ('SteamAppId', 'SteamGameId', 'STEAM_COMPAT_APP_ID', 'PORTWYN_STEAM_TOOL_ROOT'):
            environment.pop(key, None)
        result = subprocess.run([str(part) for part in command], env=environment,
                                capture_output=True, text=True, timeout=60)
        deadline = time.monotonic() + 3
        while not shown.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        time.sleep(0.3)
        return result, shown.read_text().splitlines() if shown.exists() else []

    def test_every_start_that_fails_before_proton_says_so_once(self):
        def component(guest):
            (guest.tool / 'portwyn-deps').write_text('raise SystemExit(1)\n')
            (guest.tool / 'portwyn-deps').chmod(0o755)

        def installer(guest):
            (guest.root / 'bin/flock').write_text('#!/bin/sh\nexit 1\n')

        def missing(guest):
            guest.game.unlink()

        def title(guest):
            (guest.tool / 'portwyn-title-key').write_text(
                (guest.tool / 'portwyn-title-key').read_text().replace(
                    "if __name__ == '__main__':", "if __name__ == '__main__' and sys.argv[1] == 'shell':\n"
                    "    raise SystemExit(1)\nif __name__ == '__main__':"))

        def cache(guest):
            (guest.tool / 'portwyn-shader-cache').write_text('raise SystemExit(1)\n')
        for break_it, status in ((component, 1), (installer, 1), (missing, 1), (title, 2), (cache, 2)):
            with self.subTest(case=break_it.__name__, start='Steam'):
                guest = self.guest()
                break_it(guest)
                result, started = guest.run('waitforexitandrun', guest.game, DISPLAY=':fixture', **GAME_ENVIRONMENT)
                self.assertEqual((result.returncode, started), (status, None), result.stderr)
                self.assertEqual(self.notices(guest), [('failed', 'Game.exe')], result.stderr)
                record, = [json.loads(path.read_text()) for path in (guest.share / 'sessions').glob('*.json')]
                self.assertTrue(record['launch_failure'])
            with self.subTest(case=break_it.__name__, start='desktop'):
                guest = self.guest()
                break_it(guest)
                result, dialogs = self.direct(guest, guest.tool / 'proton-run', guest.game)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual(dialogs, ['Couldn’t Start Game'], result.stderr)

    def test_a_restart_stopped_by_an_installer_says_so(self):
        guest = self.guest()
        lock = guest.root / 'compatdata' / APP / 'portwyn-dependencies.lock'
        # The offer installs, and another installer takes the prefix before the restart.
        (guest.tool / 'portwyn-deps').write_text(f"""import subprocess, sys
if '--log' in sys.argv:
    holder = subprocess.Popen([sys.executable, '-c', 'import fcntl, sys, time; '
        'lock = open(sys.argv[1], "a"); fcntl.flock(lock, fcntl.LOCK_EX); '
        'print(1, flush=True); time.sleep(5)', {str(lock)!r}], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    holder.stdout.readline()
    raise SystemExit(10)
""")
        (guest.tool / 'portwyn-deps').chmod(0o755)
        proton = guest.root / 'proton/proton'
        proton.write_text(proton.read_text().replace('    def run(self): return self.start()', f"""    def run(self):
        Path(self.env['PROTON_LOG_DIR'], '{TITLE}.log').write_text('failed')
        self.start()
        return 3"""))
        logs = guest.root / 'proton-logs'
        logs.mkdir()
        result, started = guest.run('waitforexitandrun', guest.game, DISPLAY=':fixture',
                                    PROTON_LOG_DIR=str(logs), **GAME_ENVIRONMENT)
        self.assertTrue(started, result.stderr)
        self.assertIn('relaunch stopped', result.stderr)
        self.assertEqual(self.notices(guest), [('failed', 'Game.exe')], result.stderr)

    def test_a_refusal_with_its_own_message_gets_no_second_one(self):
        guest = self.guest()
        (guest.settings / 'graphics-title-routes.json').write_text('{broken')
        result, _ = guest.run('waitforexitandrun', guest.game, DISPLAY=':fixture', **GAME_ENVIRONMENT)
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual([kind for kind, _ in self.notices(guest)], ['error'], result.stderr)
        guest = self.guest()
        (guest.settings / 'graphics-title-routes.json').write_text('{broken')
        _, dialogs = self.direct(guest, guest.tool / 'proton-run', guest.game)
        self.assertEqual(dialogs, ['Graphics Setting Unavailable'])

    def test_a_driver_probe_and_a_normal_start_say_nothing(self):
        guest = self.guest()
        (guest.root / 'bin/flock').write_text('#!/bin/sh\nexit 1\n')
        probe = guest.steam / 'd3ddriverquery64.exe'
        probe.touch()
        result, _ = guest.run('run', probe, DISPLAY=':fixture')
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.notices(guest), [])
        guest = self.guest()
        result, started = guest.run('waitforexitandrun', guest.game, DISPLAY=':fixture', **GAME_ENVIRONMENT)
        self.assertTrue(started, result.stderr)
        self.assertEqual(self.notices(guest), [])

    def test_play_says_that_it_waits_for_an_open_program(self):
        for seconds, expected in ((3, [('waiting', 'Game.exe')]), (0, [])):
            with self.subTest(seconds=seconds):
                guest = self.guest()
                adapter = guest.tool / 'portwyn-proton-steam'
                adapter.write_text(adapter.read_text().replace('IN_USE_WAIT = 10', 'IN_USE_WAIT = 1'))
                proton = guest.root / 'proton/proton'
                proton.write_text(proton.read_text().replace(
                    '    def run_proc(self, args, local_env=None): ',
                    f"    def run_proc(self, args, local_env=None):\n        if args[-1] == '-w':\n"
                    f"            import time; time.sleep({seconds})\n        ").replace(
                    'return self.start() if args[-1] in sys.argv else 0', 'return self.start() if args[-1] in sys.argv else 0', 1))
                result, started = guest.run('waitforexitandrun', guest.game, DISPLAY=':fixture', **GAME_ENVIRONMENT)
                self.assertTrue(started, result.stderr)
                self.assertEqual(self.notices(guest), expected, result.stderr)
        with mock.patch('subprocess.Popen') as spawn:
            D['RouteNotificationMonitor'].show(dict(kind='waiting', program='Game.exe', message='launch'))
        title, message = spawn.call_args.args[0][2:]
        self.assertEqual(title, 'Another Program Is Open')
        self.assertIn('Game.exe starts when', message)

    def test_a_missing_file_opened_from_the_desktop_says_so(self):
        guest = self.guest()
        launcher = guest.root / 'open-exe'
        launcher.write_text((RUNTIME / 'portwyn-open-exe').read_text().replace('/usr/local/bin', str(guest.tool)))
        result, dialogs = self.direct(guest, '/bin/sh', launcher, guest.root / 'Gone.exe')
        self.assertEqual(result.returncode, 1)
        self.assertEqual(dialogs, ['Couldn’t Start Game'], result.stderr)

    def test_a_refused_helper_tells_the_player(self):
        with tempfile.TemporaryDirectory() as directory:
            share = Path(directory)
            env = dict(DISPLAY=':fixture', STEAM_COMPAT_APP_ID=APP)
            env.update(D['route_notification_environment']('run', '/Steam/legacycompat/' + HELPER, env))
            shown = []
            monitor = D['RouteNotificationMonitor'](share, env={'DISPLAY': ':fixture'}, notify=shown.append)
            with contextlib.redirect_stderr(io.StringIO()):
                D['route_notice'](REJECTED, env, share)
            self.assertEqual(monitor.poll(), 1)
            self.assertFalse((share / 'sessions').exists() and list((share / 'sessions').iterdir()))
            busy = dict(shown[0], message=REJECTED + ':reason=prefix-in-use')
            for item, text in ((shown[0], 'may not start'), (busy, 'Close that program')):
                with mock.patch('subprocess.Popen') as spawn:
                    D['RouteNotificationMonitor'].show(item)
                title, message = spawn.call_args.args[0][2:]
                self.assertEqual(title, 'Game Setup Didn’t Finish')
                self.assertIn(text, message)
                self.assertNotIn(HELPER, message)


if __name__ == '__main__':
    unittest.main()
