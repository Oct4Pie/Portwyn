"""Guest game identity: the shared rules and each launcher's adapter."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

ROOT = Path(__file__).resolve().parents[3]
RUNTIME = ROOT / 'guest/runtime'
KEYS = runpy.run_path(str(RUNTIME / 'portwyn-title-key'))
STEAM = runpy.run_path(str(RUNTIME / 'portwyn-store-steam'))
HEROIC = runpy.run_path(str(RUNTIME / 'portwyn-store-heroic'))
CASES = json.loads((ROOT / 'config/title-key-cases.json').read_text())


def heroic_home(root):
    """A Heroic config with one game per store and a Linux-only Epic game."""
    config = root / '.config/heroic'
    games = root / 'Games'
    for name in ('Sugar', 'Witcher', 'Quake', 'Tux'):
        (games / name).mkdir(parents=True)
    write = lambda path, value: (path.parent.mkdir(parents=True, exist_ok=True), path.write_text(json.dumps(value)))
    write(config / 'legendaryConfig/legendary/installed.json', {
        'Sugar': dict(app_name='Sugar', title='Sugar Game', version='1.0.3+CL-12', platform='Win32',
                      install_path=str(games / 'Sugar'), is_dlc=False),
        'Tux': dict(app_name='Tux', title='Tux', version='1', platform='Linux',
                    install_path=str(games / 'Tux'), is_dlc=False),
        '../evil': dict(app_name='../evil', title='Evil', version='1', platform='Windows',
                        install_path=str(games / 'Sugar'), is_dlc=False),
    })
    write(config / 'gog_store/installed.json', {'installed': [
        dict(appName='1207658924', platform='windows', install_path=str(games / 'Witcher'),
             version='2.1', buildId='57241521838466560')]})
    write(config / 'nile_config/nile/installed.json', [
        dict(id='amzn1.adg.product.0001', path=str(games / 'Quake'), version='4c2e5d6f')])
    art = 'https://example.invalid/sugar.png'
    write(config / 'store_cache/legendary_library.json', {'library': [
        dict(app_name='Sugar', title='Sugar: The Game', art_square=art)]})
    cache = config / 'images-cache'
    cache.mkdir()
    import hashlib
    (cache / hashlib.sha256(art.encode()).hexdigest()).write_bytes(b'\x89PNG fixture')
    return root


class SharedRules(unittest.TestCase):
    def test_the_shared_cases(self):
        stores = CASES['stores']
        self.assertEqual(set(stores), set(KEYS['STORES']))
        for token, case in stores.items():
            store = KEYS['STORES'][token]
            self.assertEqual(store.prefix, case['prefix'])
            for app in case['valid_ids']:
                title = KEYS['make'](token, app)
                self.assertEqual(KEYS['parse'](title), (token, app))
                self.assertEqual(KEYS['shareable'](title), case['shareable'], title)
            for app in case['private_ids']:
                self.assertFalse(KEYS['shareable'](KEYS['make'](token, app)))
            for app in case['invalid_ids']:
                self.assertIsNone(KEYS['make'](token, app), (token, app))
            for build in case['valid_builds']:
                self.assertTrue(store.valid_build(build), (token, build))
            for build in case['invalid_builds']:
                self.assertFalse(store.valid_build(build), (token, build))
        for title in CASES['invalid_title_ids']:
            self.assertFalse(KEYS['valid'](title), title)

    def test_mac_share_file_names_match_the_app(self):
        for title, name in CASES['file_names'].items():
            self.assertEqual(KEYS['file_name'](title), name)
            self.assertEqual(KEYS['from_file_name'](name), title)
            self.assertEqual(name, name.lower())
        for name in CASES['invalid_file_names']:
            self.assertFalse(KEYS['valid'](KEYS['from_file_name'](name) or ''), name)

    def test_steam_storage_keeps_bare_app_ids(self):
        self.assertEqual(KEYS['legacy_app_id']('steam-570'), '570')
        self.assertEqual(KEYS['from_legacy']('570'), 'steam-570')
        self.assertEqual(KEYS['storage_id']('epic-Sugar'), 'epic-Sugar')
        self.assertEqual(KEYS['storage_id']('exe-' + 'a' * 64), '')
        self.assertEqual(KEYS['window_class']('steam-570'), 'steam_app_570')
        self.assertEqual(KEYS['window_class']('gog-1'),
                         'steam_app_portwyn-42cab578d391ca4e24576f20f9302bef4ddd005e58d3f5cc5b43a658b838a2ee')
        self.assertNotEqual(KEYS['window_class']('epic-Sugar'), KEYS['window_class']('epic-sugar'))


class Adapters(unittest.TestCase):
    def test_launch_titles_prefer_the_launcher_that_started_the_game(self):
        program = '/games/App.exe'
        heroic = dict(HEROIC_APP_SOURCE='epic', HEROIC_APP_NAME='Sugar', STEAM_COMPAT_APP_ID='0', SteamAppId='0')
        self.assertEqual(KEYS['launch'](heroic, program), 'epic-Sugar')
        self.assertEqual(KEYS['launch'](dict(STEAM_COMPAT_APP_ID='570'), program), 'steam-570')
        self.assertEqual(KEYS['launch'](dict(SteamAppId='0'), program), KEYS['executable_id'](program))
        # An unsafe store name falls back to the program, never a renamed ID.
        bad = dict(HEROIC_APP_SOURCE='epic', HEROIC_APP_NAME='../x')
        self.assertEqual(KEYS['launch'](bad, program), KEYS['executable_id'](program))
        self.assertIsNone(HEROIC['launch_title'](dict(HEROIC_APP_SOURCE='sideload', HEROIC_APP_NAME='x')))

    def test_builds_come_from_each_launchers_install_records(self):
        with tempfile.TemporaryDirectory() as name:
            home = heroic_home(Path(name))
            apps = home / '.local/share/Steam/steamapps'
            apps.mkdir(parents=True)
            (apps / 'appmanifest_570.acf').write_text('"AppState"\n{\n\t"appid"\t"570"\n\t"buildid"\t"1234567"\n}\n')
            self.assertEqual(KEYS['build']('steam-570', home), '1234567')
            self.assertEqual(KEYS['build']('epic-Sugar', home), '1.0.3+CL-12')
            self.assertEqual(KEYS['build']('gog-1207658924', home), '57241521838466560')
            self.assertEqual(KEYS['build']('amazon-amzn1.adg.product.0001', home), '4c2e5d6f')
            self.assertIsNone(KEYS['build']('steam-10', home))
            self.assertIsNone(KEYS['build']('exe-' + 'a' * 64, home))

    def test_heroic_lists_installed_windows_games_with_cached_art(self):
        with tempfile.TemporaryDirectory() as name:
            home = heroic_home(Path(name))
            valid = lambda store, app: KEYS['make'](store, app) is not None
            games = {(g['store'], g['app']): g for g in HEROIC['installed_games'](home, valid)}
            self.assertEqual(set(games), {('epic', 'Sugar'), ('gog', '1207658924'),
                                          ('amazon', 'amzn1.adg.product.0001')})
            sugar = games[('epic', 'Sugar')]
            self.assertEqual(sugar['title'], 'Sugar: The Game')
            self.assertTrue(sugar['installed'])
            self.assertTrue(Path(sugar['art']).is_file())
            self.assertEqual(sugar['launch_url'], 'heroic://launch?appName=Sugar&runner=legendary')
            self.assertEqual(games[('amazon', 'amzn1.adg.product.0001')]['launch_url'],
                             'heroic://launch?appName=amzn1.adg.product.0001&runner=nile')

    def test_missing_or_hostile_records_are_ignored(self):
        with tempfile.TemporaryDirectory() as name:
            home = Path(name)
            self.assertEqual(HEROIC['installed_games'](home, lambda *_: True), [])
            path = home / '.config/heroic/gog_store/installed.json'
            path.parent.mkdir(parents=True)
            path.write_text('{"installed": "nope"}')
            self.assertEqual(HEROIC['installed_games'](home, lambda *_: True), [])


class Consumers(unittest.TestCase):
    def test_proton_logs_and_cache_namespaces_follow_the_title(self):
        diagnostics = runpy.run_path(str(RUNTIME / 'portwyn-game-diagnostics'))
        name = diagnostics['proton_log_name']
        self.assertEqual(name(dict(PORTWYN_ROUTE_TITLE_ID='steam-570', SteamGameId='570')), 'steam-570.log')
        self.assertEqual(name(dict(PORTWYN_ROUTE_TITLE_ID='epic-Sugar', SteamGameId='heroic-Sugar')), 'epic-+sugar.log')
        self.assertEqual(name(dict(PORTWYN_ROUTE_TITLE_ID='exe-' + 'a' * 64, SteamGameId='heroic-0')),
                         'exe-' + 'a' * 64 + '.log')
        cache = runpy.run_path(str(RUNTIME / 'portwyn-shader-cache'))
        self.assertEqual(cache['launch_identity']('steam-570', '/x.exe'), '570')
        self.assertEqual(cache['launch_identity']('570', '/x.exe'), '570')
        self.assertEqual(cache['launch_identity']('epic-Sugar', '/x.exe'), 'epic-Sugar')
        self.assertEqual(cache['title_id']('570', ''), 'steam-570')
        self.assertEqual(cache['title_id']('epic-Sugar', ''), 'epic-Sugar')
        self.assertTrue(cache['title_id']('exe-' + 'b' * 64, '').startswith('portable-'))
        self.assertTrue(cache['valid_recording_id']('gog-1207658924'))
        self.assertFalse(cache['valid_recording_id']('steam-570'))
        self.assertTrue(cache['cache_title_name']('amazon-amzn1.x'))
        self.assertFalse(cache['cache_title_name']('heroic-x'))

    def test_route_snapshot_keys(self):
        routes = runpy.run_path(str(RUNTIME / 'portwyn-title-routes'))
        self.assertEqual(routes['identity']('/x.exe', 'epic-Sugar'), 'epic-Sugar')
        self.assertEqual(routes['identity']('/x.exe', '570'), 'steam-570')
        self.assertTrue(routes['identity']('/x.exe', 'unknown').startswith('exe-'))
        with tempfile.TemporaryDirectory() as name:
            keys = {'PORTWYN_API_' + api + '_PROFILE' for api in
                    ('VULKAN', 'OPENGL', 'D3D8', 'D3D9', 'D3D10', 'D3D11', 'D3D12')}
            title = dict(profiles={key: 'dxvk-kosmickrisp' if 'D3D11' in key else '' for key in keys})
            path = Path(name) / 'routes.json'
            path.write_text(json.dumps(dict(schema_version=1, titles={'epic-Sugar': title, '570': title},
                                            profiles=dict.fromkeys(keys, ''))))
            for key in ('epic-Sugar', 'steam-570', '570'):
                with mock.patch('sys.stderr'):
                    self.assertEqual(routes['selection'](path, key)['PORTWYN_API_D3D11_PROFILE'], 'dxvk-kosmickrisp')

    def test_command_line(self):
        helper = str(RUNTIME / 'portwyn-title-key')
        env = dict(os.environ, HEROIC_APP_SOURCE='gog', HEROIC_APP_NAME='1207658924')
        result = subprocess.run([sys.executable, '-I', helper, 'shell', '', '/x.exe'],
                                env=env, capture_output=True, text=True, check=True)
        self.assertEqual(result.stdout.strip(),
                         'title_id=gog-1207658924 title_storage_id=gog-1207658924 title_window_class='
                         + KEYS['window_class']('gog-1207658924'))
        result = subprocess.run([sys.executable, '-I', helper, 'shell', '570', '/replayer'],
                                capture_output=True, text=True, check=True)
        self.assertEqual(result.stdout.strip(), 'title_id=steam-570 title_storage_id=570 title_window_class=steam_app_570')
        self.assertEqual(subprocess.run([sys.executable, '-I', helper, 'check', 'heroic-x']).returncode, 1)


if __name__ == '__main__':
    unittest.main()
