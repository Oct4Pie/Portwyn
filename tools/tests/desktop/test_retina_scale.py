"""Retina (2x) policy for X11 clients, Wine prefixes and the wlroots patches."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
import unittest.mock

ROOT = Path(__file__).resolve().parents[3]
SESSION = (ROOT / 'guest/runtime/portwyn-labwc-session').read_text()
AUTOSTART = (ROOT / 'guest/runtime/labwc-autostart').read_text()
D = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-game-diagnostics'))


def stub(directory, name, body):
    path = directory / name
    path.write_text('#!/bin/sh\n' + body)
    path.chmod(0o755)


class SessionScaleTests(unittest.TestCase):
    def run_policy(self, scale, cmdline):
        policy = SESSION[SESSION.index('unset GDK_SCALE QT_SCALE_FACTOR'):SESSION.index('\ncd "$HOME"')]
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'cmdline'
            path.write_text(cmdline)
            script = policy.replace('/proc/cmdline', str(path)) + (
                '\nprintf "%s|%s|%s|%s" "$PORTWYN_X11_SCALE" "${PORTWYN_XWAYLAND_NATIVE_SCALE-unset}"'
                ' "${XCURSOR_SIZE-unset}" "${STEAM_FORCE_DESKTOPUI_SCALING-unset}"')
            result = subprocess.run(
                ['/bin/sh', '-eu', '-c', script], text=True, capture_output=True, timeout=30,
                env={'PATH': '/usr/bin:/bin', 'PORTWYN_DESKTOP_SCALE': scale,
                     'XCURSOR_SIZE': '16', 'STEAM_FORCE_DESKTOPUI_SCALING': '2'})
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout

    def test_native_xwayland_leaves_cursor_size_to_each_client_type(self):
        self.assertEqual(self.run_policy('2', 'portwyn.desktop_scale=2'), '2|2|unset|unset')

    def test_standard_and_stock_xwayland_share_one_cursor_size(self):
        self.assertEqual(self.run_policy('1', ''), '1|unset|24|unset')
        self.assertEqual(self.run_policy('2', 'portwyn.desktop_scale=2 portwyn.xwayland_native=0'),
                         '1|unset|24|unset')


class X11ResourceTests(unittest.TestCase):
    def run_autostart(self, scale):
        block = AUTOSTART[AUTOSTART.index('x11_scale='):AUTOSTART.index('\nready=0\n')]
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            stub(root, 'timeout', 'shift\nexec "$@"\n')
            stub(root, 'xrdb', 'cat > "$STUB_ROOT/resources"\n')
            stub(root, 'xrandr', 'if test "$#" = 0; then\n'
                 '  printf "Screen 0: current 2560 x 1440\\nVirtual-1 connected 2560x1440+0+0\\n"\n'
                 'else\n  printf "%s\\n" "$*" > "$STUB_ROOT/primary"\nfi\n')
            result = subprocess.run(
                ['/bin/sh', '-eu', '-c', block], text=True, capture_output=True, timeout=30,
                env={'PATH': f'{root}:/usr/bin:/bin', 'STUB_ROOT': name,
                     **({'PORTWYN_X11_SCALE': scale} if scale else {})})
            self.assertEqual(result.returncode, 0, result.stderr)
            resources = dict(line.split(': ', 1)
                             for line in (root / 'resources').read_text().splitlines())
            return resources, (root / 'primary').read_text().strip()

    def test_native_scale_doubles_text_dpi_and_cursor_pixels(self):
        resources, primary = self.run_autostart('2')
        self.assertEqual(resources['Xft.dpi'], '192')
        self.assertEqual(resources['Xcursor.size'], '48')
        self.assertEqual(resources['Xcursor.theme'], 'Adwaita')
        self.assertEqual(primary, '--output Virtual-1 --primary')

    def test_standard_scale_and_bad_values_use_96(self):
        for scale in ('1', '3', None):
            with self.subTest(scale=scale):
                resources, _ = self.run_autostart(scale)
                self.assertEqual(resources['Xft.dpi'], '96')
                self.assertEqual(resources['Xcursor.size'], '24')


USER_REG = '''WINE REGISTRY Version 2
;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000

[Control Panel\\\\Colors] 1791961715
"LogPixels"=dword:00000078

[Control Panel\\\\Desktop] 1791961715
"FontSmoothing"="2"
{dpi}
[Control Panel\\\\Mouse] 1791961715
'''


class PrefixDpiTests(unittest.TestCase):
    def prefix(self, root, dpi=None, applied=None):
        pfx = root / 'pfx'
        pfx.mkdir(parents=True, exist_ok=True)
        line = f'"LogPixels"=dword:{dpi:08x}' if dpi is not None else ''
        (pfx / 'user.reg').write_text(USER_REG.format(dpi=line))
        if applied is not None:
            (root / 'portwyn-display-dpi').write_text(f'{applied}\n')
        wine = root / 'wine'
        stub(root, 'wine', 'printf "%s\\n" "$*" >> "$STUB_LOG"\n')
        env = {'STEAM_COMPAT_DATA_PATH': str(root), 'STUB_LOG': str(root / 'calls'),
               'PATH': os.environ.get('PATH', '/usr/bin:/bin')}
        return wine, env

    def configure(self, wine, env, cmdline=Path('/nonexistent')):
        with contextlib.redirect_stderr(io.StringIO()):
            return D['configure_display_dpi'](str(wine), env, cmdline=cmdline)

    def calls(self, root):
        path = root / 'calls'
        return path.read_text().splitlines() if path.exists() else []

    def test_registry_reads_only_the_desktop_key(self):
        self.assertIsNone(D['registry_dpi'](USER_REG.format(dpi='')))
        self.assertEqual(D['registry_dpi'](USER_REG.format(dpi='"LogPixels"=dword:000000c0')), 192)

    def test_scale_comes_from_the_session_or_its_command_line_rule(self):
        with tempfile.TemporaryDirectory() as name:
            cmdline = Path(name) / 'cmdline'
            cmdline.write_text('quiet portwyn.desktop_scale=2\n')
            self.assertEqual(D['desktop_dpi']({}, cmdline), 192)
            self.assertEqual(D['desktop_dpi']({'PORTWYN_X11_SCALE': '1'}, cmdline), 96)
            cmdline.write_text('portwyn.desktop_scale=2 portwyn.xwayland_native=0\n')
            self.assertEqual(D['desktop_dpi']({}, cmdline), 96)
            self.assertEqual(D['desktop_dpi']({'PORTWYN_X11_SCALE': '2'}, cmdline), 192)

    def test_retina_sets_192_once_and_records_it(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            wine, env = self.prefix(root)
            env['PORTWYN_X11_SCALE'] = '2'
            self.assertEqual(self.configure(wine, env), 'set')
            self.assertEqual(self.calls(root), [
                'reg.exe add HKCU\\Control Panel\\Desktop /v LogPixels /t REG_DWORD /d 192 /f'])
            self.assertEqual((root / 'portwyn-display-dpi').read_text(), '192\n')
            self.prefix(root, dpi=192)
            self.assertEqual(self.configure(wine, env), 'unchanged')
            self.assertEqual(len(self.calls(root)), 1)

    def test_standard_restores_96_only_over_portwyns_value(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            wine, env = self.prefix(root, dpi=192, applied=192)
            env['PORTWYN_X11_SCALE'] = '1'
            self.assertEqual(self.configure(wine, env), 'set')
            self.assertTrue(self.calls(root)[0].endswith('/d 96 /f'))
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            wine, env = self.prefix(root)
            env['PORTWYN_X11_SCALE'] = '1'
            self.assertEqual(self.configure(wine, env), 'unchanged')
            self.assertEqual(self.calls(root), [])

    def test_a_players_own_dpi_is_kept(self):
        for scale, dpi, applied in (('2', 144, None), ('1', 120, 192), ('1', 192, None)):
            with self.subTest(scale=scale, dpi=dpi), tempfile.TemporaryDirectory() as name:
                root = Path(name)
                wine, env = self.prefix(root, dpi=dpi, applied=applied)
                env['PORTWYN_X11_SCALE'] = scale
                self.assertEqual(self.configure(wine, env), 'kept')
                self.assertEqual(self.calls(root), [])

    def test_a_failed_registry_write_records_nothing(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            _, env = self.prefix(root)
            env['PORTWYN_X11_SCALE'] = '2'
            stub(root, 'broken', 'exit 3\n')
            self.assertEqual(self.configure(root / 'broken', env), 'failed')
            self.assertFalse((root / 'portwyn-display-dpi').exists())

    def test_both_launch_paths_apply_it(self):
        steam = (ROOT / 'guest/runtime/portwyn-proton-steam').read_text()
        self.assertIn("diagnostics['configure_display_dpi'](proton.g_proton.wine_bin", steam)
        self.assertLess(steam.index("configure_display_dpi"), steam.index("proton.g_session.run()"))
        main = (ROOT / 'guest/runtime/portwyn-game-diagnostics').read_text().split('def main():', 1)[1]
        self.assertIn("configure_display_dpi(sys.argv[2], dict(os.environ), sys.stderr)", main)


LAYERS = 'HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers'
LAYERS_REG = USER_REG + '''
[Software\\\\Microsoft\\\\Windows NT\\\\CurrentVersion\\\\AppCompatFlags\\\\Layers] 1791961715
{values}
'''


class DpiAwarenessTests(unittest.TestCase):
    """Library > Resolution on Retina."""

    def prefix(self, root, values='', owned=None):
        pfx = root / 'pfx'
        pfx.mkdir(parents=True, exist_ok=True)
        (pfx / 'user.reg').write_text(LAYERS_REG.format(dpi='', values=values))
        if owned is not None:
            (root / 'portwyn-dpi-unaware').write_text(owned)
        stub(root, 'wine', 'printf "%s\\n" "$*" >> "$STUB_LOG"\n')
        env = {'STEAM_COMPAT_DATA_PATH': str(root), 'STUB_LOG': str(root / 'calls'),
               'PATH': os.environ.get('PATH', '/usr/bin:/bin'), 'PORTWYN_X11_SCALE': '2'}
        return root / 'wine', env

    def configure(self, wine, env, program='C:\\Games\\Game.exe'):
        with contextlib.redirect_stderr(io.StringIO()):
            return D['configure_dpi_awareness'](str(wine), env, program, cmdline=Path('/nonexistent'))

    def calls(self, root):
        path = root / 'calls'
        return path.read_text().splitlines() if path.exists() else []

    def game(self, name):
        root = Path(name) / 'steamapps' / 'compatdata' / '230410'
        root.mkdir(parents=True)
        return root

    def test_registry_reads_the_layers_key(self):
        text = LAYERS_REG.format(dpi='', values='@="~ DPIUNAWARE"\n"game.exe"="~ HIGHDPIAWARE"')
        self.assertEqual(D['registry_layers'](text), {'@': '~ DPIUNAWARE', 'game.exe': '~ HIGHDPIAWARE'})
        self.assertEqual(D['registry_layers'](USER_REG.format(dpi='')), {})

    def test_registry_names_outside_ascii_are_read_as_wine_writes_them(self):
        # U+30B2 U+30FC U+30E0, then U+E9 before a hex digit, then U+1F3AE.
        values = ('"\\x30b2\\x30fc\\x30e0.exe"="~ DPIUNAWARE"\n"\\x00e9a.exe"="~ DPIUNAWARE"\n'
                  '"\\xd83c\\xdfae.exe"="~ DPIUNAWARE"\n"a\\\\x41.exe"="~ DPIUNAWARE"')
        self.assertEqual(set(D['registry_layers'](LAYERS_REG.format(dpi='', values=values))),
                         {'\u30b2\u30fc\u30e0.exe', '\u00e9a.exe', '\U0001f3ae.exe', 'a\\x41.exe'})
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / 'proton-prefix'
            root.mkdir()
            wine, env = self.prefix(root, values, owned='\u30b2\u30fc\u30e0.exe\n')
            self.assertEqual(self.configure(wine, env, '/games/\u30b2\u30fc\u30e0.exe'), 'unchanged')
            self.assertEqual(self.calls(root), [])

    def test_a_full_disk_does_not_stop_the_game(self):
        with tempfile.TemporaryDirectory() as name:
            root = self.game(name)
            wine, env = self.prefix(root)
            with unittest.mock.patch.object(Path, 'write_text', side_effect=OSError(28, 'No space left on device')):
                self.assertEqual(self.configure(wine, env), 'add')
                with contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(D['configure_display_dpi'](str(wine), env, cmdline=Path('/nonexistent')), 'set')

    def test_standard_marks_a_steam_prefix_unaware_once(self):
        with tempfile.TemporaryDirectory() as name:
            root = self.game(name)
            wine, env = self.prefix(root)
            self.assertEqual(self.configure(wine, env), 'add')
            self.assertEqual(self.calls(root), [f'reg.exe add {LAYERS} /ve /d ~ DPIUNAWARE /f'])
            self.assertEqual((root / 'portwyn-dpi-unaware').read_text(), '@\n')
            self.prefix(root, '@="~ DPIUNAWARE"')
            self.assertEqual(self.configure(wine, env), 'unchanged')
            self.assertEqual(len(self.calls(root)), 1)

    def test_desktop_programs_are_marked_one_by_one(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / 'proton-prefix'
            root.mkdir()
            wine, env = self.prefix(root)
            self.assertEqual(self.configure(wine, env, '/home/portwyn/Games/Setup.EXE'), 'add')
            self.assertEqual(self.calls(root), [f'reg.exe add {LAYERS} /v setup.exe /d ~ DPIUNAWARE /f'])
            self.assertEqual(self.configure(wine, env, '/home/portwyn/Games/setup.msi'), 'no-program')

    def test_full_requests_real_pixels_and_standard_restores_doubling(self):
        with tempfile.TemporaryDirectory() as name:
            root = self.game(name)
            wine, env = self.prefix(root, '@="~ DPIUNAWARE"', owned='@\n')
            env['PORTWYN_RETINA_RESOLUTION'] = 'full'
            self.assertEqual(self.configure(wine, env), 'add')
            self.assertEqual(self.calls(root), [f'reg.exe add {LAYERS} /ve /d ~ HIGHDPIAWARE /f'])
            self.prefix(root, '@="~ HIGHDPIAWARE"')
            for preset in ('quality', 'balanced', 'performance'):
                env['PORTWYN_UPSCALING'] = preset
                self.assertEqual(self.configure(wine, env), 'unchanged')
            env.pop('PORTWYN_UPSCALING')
            env.pop('PORTWYN_RETINA_RESOLUTION')
            self.assertEqual(self.configure(wine, env), 'add')
            self.assertEqual(self.calls(root)[1:], [f'reg.exe add {LAYERS} /ve /d ~ DPIUNAWARE /f'])

    def test_standard_desktop_removes_only_portwyns_flag(self):
        for flag, owned in (('DPIUNAWARE', '@\n'), ('HIGHDPIAWARE', 'full:@\n')):
            with self.subTest(flag=flag), tempfile.TemporaryDirectory() as name:
                root = self.game(name)
                wine, env = self.prefix(root, f'@="~ {flag}"', owned=owned)
                env['PORTWYN_X11_SCALE'] = '1'
                self.assertEqual(self.configure(wine, env), 'delete')
                self.assertEqual(self.calls(root), [f'reg.exe delete {LAYERS} /ve /f'])
                self.assertEqual((root / 'portwyn-dpi-unaware').read_text(), '')
            with tempfile.TemporaryDirectory() as name:
                root = self.game(name)
                wine, env = self.prefix(root, f'@="~ {flag}"')
                env['PORTWYN_X11_SCALE'] = '1'
                self.assertEqual(self.configure(wine, env), 'unchanged')
                self.assertEqual(self.calls(root), [])

    def test_heroic_children_use_the_game_prefix_and_old_launcher_flag_is_removed(self):
        with tempfile.TemporaryDirectory() as name:
            home = Path(name) / 'player'
            alias = Path(name) / 'old-home'
            home.mkdir()
            alias.symlink_to(home, target_is_directory=True)
            root = alias / 'Games/Heroic/Prefixes/Example'
            wine, env = self.prefix(root, '"game.exe"="~ DPIUNAWARE"', owned='game.exe\n')
            env.update(PORTWYN_HEROIC='1', HOME=str(home), PORTWYN_RETINA_RESOLUTION='full')
            self.assertEqual(self.configure(wine, env), 'add')
            self.assertEqual(self.calls(root), [
                f'reg.exe delete {LAYERS} /v game.exe /f',
                f'reg.exe add {LAYERS} /ve /d ~ HIGHDPIAWARE /f',
            ])
            self.assertEqual((root / 'portwyn-dpi-unaware').read_text(), 'full:@\n')

    def test_shared_prefix_full_is_scoped_to_an_executable(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / 'Prefixes/Shared'
            wine, env = self.prefix(root)
            env.update(PORTWYN_HEROIC='1', HOME=name, PORTWYN_RETINA_RESOLUTION='full')
            self.assertEqual(self.configure(wine, env), 'add')
            self.assertEqual(self.calls(root), [f'reg.exe add {LAYERS} /v game.exe /d ~ HIGHDPIAWARE /f'])
            self.prefix(root, '"game.exe"="~ DPIUNAWARE"')
            self.assertEqual(self.configure(wine, env), 'unchanged')
            self.assertEqual(len(self.calls(root)), 1)
            self.assertEqual((root / 'portwyn-dpi-unaware').read_text(), '')

    def test_a_players_own_flags_are_kept(self):
        with tempfile.TemporaryDirectory() as name:
            root = self.game(name)
            wine, env = self.prefix(root, '@="~ WIN7RTM"')
            self.assertEqual(self.configure(wine, env), 'unchanged')
            env['PORTWYN_RETINA_RESOLUTION'] = 'full'
            self.prefix(root, '@="~ WIN7RTM"', owned='@\n')
            self.assertEqual(self.configure(wine, env), 'unchanged')
            self.assertEqual(self.calls(root), [])
            self.assertEqual((root / 'portwyn-dpi-unaware').read_text(), '')

    def test_a_failed_write_records_nothing(self):
        with tempfile.TemporaryDirectory() as name:
            root = self.game(name)
            _, env = self.prefix(root)
            stub(root, 'broken', 'exit 3\n')
            self.assertEqual(self.configure(root / 'broken', env), 'failed')
            self.assertFalse((root / 'portwyn-dpi-unaware').exists())

    def test_integer_scaling_only_for_standard_at_retina(self):
        env = {'PORTWYN_X11_SCALE': '2'}
        nowhere = Path('/nonexistent')
        self.assertEqual(D['environment'](env, cmdline=nowhere)['WINE_FULLSCREEN_INTEGER_SCALING'], '1')
        for other in ({'PORTWYN_RETINA_RESOLUTION': 'full'}, {'PORTWYN_X11_SCALE': '1'},
                      {'WINE_FULLSCREEN_INTEGER_SCALING': '0'}):
            with self.subTest(**other):
                self.assertNotIn('WINE_FULLSCREEN_INTEGER_SCALING',
                                 D['environment'](env | other, cmdline=nowhere))

    def test_the_host_list_selects_full(self):
        routes = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-title-routes'))
        keys = sorted(routes['KEYS'])
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            for snapshot, app, wanted in (
                    ({'retina_full_apps': ['230410']}, '230410', 'full'),
                    ({'retina_full_apps': ['230410']}, '480', 'standard'),
                    ({}, '230410', 'standard')):
                path.write_text(json.dumps({'schema_version': 1, 'titles': {},
                                            'profiles': dict.fromkeys(keys, '')} | snapshot))
                with self.subTest(app=app, snapshot=snapshot), contextlib.redirect_stderr(io.StringIO()):
                    exports = routes['selection'](path, app)
                    self.assertEqual(exports.get('PORTWYN_RETINA_RESOLUTION', 'standard'), wanted)
            path.write_text(json.dumps({'schema_version': 1, 'titles': {}, 'retina_full_apps': '230410',
                                        'profiles': dict.fromkeys(keys, '')}))
            with self.assertRaises(ValueError):
                routes['selection'](path, '230410')

    def test_lnii_resolved_default_is_applied_only_on_retina(self):
        routes = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-title-routes'))
        with tempfile.TemporaryDirectory() as name, contextlib.redirect_stderr(io.StringIO()):
            root = Path(name)
            path = root / 'routes.json'
            # The host resolves title defaults and any explicit override before publication.
            snapshot = {'schema_version': 1, 'titles': {}, 'profiles': dict.fromkeys(sorted(routes['KEYS']), '')}
            for selected in (['1443440'], []):
                path.write_text(json.dumps(snapshot | {'retina_full_apps': selected}))
                for app in ('1443440', '1443441', 'gog-1443440'):
                    full = app in selected
                    exports = routes['selection'](path, app)
                    self.assertEqual(exports.get('PORTWYN_RETINA_RESOLUTION', 'standard'), 'full' if full else 'standard')
                    for scale in ('1', '2'):
                        prefix = root / 'compatdata' / app
                        wine, env = self.prefix(prefix)
                        env |= exports | {'PORTWYN_X11_SCALE': scale}
                        actual = self.configure(wine, env)
                        if scale == '1':
                            self.assertEqual(actual, 'unchanged')
                            self.assertEqual(self.calls(prefix), [])
                        else:
                            self.assertEqual(actual, 'add')
                            layer = 'HIGHDPIAWARE' if full else 'DPIUNAWARE'
                            self.assertEqual(self.calls(prefix), [f'reg.exe add {LAYERS} /ve /d ~ {layer} /f'])
                            (prefix / 'calls').unlink()
                        self.assertEqual(
                            'WINE_FULLSCREEN_INTEGER_SCALING' in D['environment'](env, cmdline=Path('/nonexistent')),
                            scale == '2' and not full
                        )

    def test_both_launch_paths_apply_it(self):
        steam = (ROOT / 'guest/runtime/portwyn-proton-steam').read_text()
        self.assertLess(steam.index("diagnostics['configure_dpi_awareness']"), steam.index("proton.g_session.run()"))
        run = (ROOT / 'guest/runtime/proton-run').read_text()
        self.assertIn('portwyn-game-diagnostics" prefix "$proton/files/bin-arm64/wine" "$program"', run)
        self.assertIn('PORTWYN_RETINA_RESOLUTION', run.split('policy_snapshot=', 1)[1].split('if test -e', 1)[0])

    def test_direct_scanout_is_for_chosen_games_only(self):
        routes = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-title-routes'))
        with tempfile.TemporaryDirectory() as name, contextlib.redirect_stderr(io.StringIO()):
            path = Path(name) / 'routes.json'
            snapshot = {'schema_version': 1, 'titles': {}, 'profiles': dict.fromkeys(sorted(routes['KEYS']), '')}
            for chosen, app, wanted in ((None, '480', None), (['480'], '480', '1'), (['480'], '42', None)):
                path.write_text(json.dumps(snapshot | ({} if chosen is None else {'direct_scanout_apps': chosen})))
                self.assertEqual(routes['selection'](path, app).get('PORTWYN_DIRECT_SCANOUT'), wanted)
            path.write_text(json.dumps(snapshot | {'direct_scanout_apps': '480'}))
            with self.assertRaises(ValueError):
                routes['selection'](path, '480')

    def test_upscaling_uses_the_reduced_mode_once_and_only_for_its_game(self):
        routes = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-title-routes'))
        with tempfile.TemporaryDirectory() as name, contextlib.redirect_stderr(io.StringIO()):
            path = Path(name) / 'routes.json'
            for mode in ('quality', 'balanced', 'performance', 'off', None, '2x'):
                path.write_text(json.dumps({'schema_version': 1, 'titles': {},
                                            'profiles': dict.fromkeys(sorted(routes['KEYS']), ''),
                                            'upscaling_apps': {'480': mode}}))
                self.assertNotIn('PORTWYN_UPSCALING', routes['selection'](path, '230410'))
                if mode in (None, '2x'):
                    with self.assertRaises(ValueError):
                        routes['selection'](path, '480')
                    continue
                selected = routes['selection'](path, '480')
                self.assertEqual(selected.get('PORTWYN_UPSCALING', 'off'), mode)
                self.assertEqual(selected.get('PORTWYN_RETINA_RESOLUTION') == 'full', mode != 'off')


if __name__ == '__main__':
    unittest.main()
