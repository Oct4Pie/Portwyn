
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import errno
import hashlib
from importlib.machinery import SourceFileLoader
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

loader = SourceFileLoader('steam_policy', str(Path(__file__).resolve().parents[2] / 'guest/runtime/portwyn-steam-policy'))
policy = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(policy)


class SteamPolicyTests(unittest.TestCase):
    def test_retired_warframe_override_does_not_change_topology(self):
        for operation, verb, program, extra, expected in (
            ('run', 'run', 'Launcher.exe', {}, None),
            ('run', 'waitforexitandrun', 'Warframe.x64.exe', {}, None),
            ('run', 'run', 'Launcher.exe', {'PORTWYN_WARFRAME_CPU_TOPOLOGY': '0'}, None),
            ('run', 'run', 'Launcher.exe', {'PORTWYN_WARFRAME_CPU_TOPOLOGY': None}, None),
            ('run', 'run', 'Launcher.exe',
             {'SteamAppId': '238960', 'STEAM_COMPAT_APP_ID': '238960'}, None),
            ('run', 'run', 'Launcher.exe', {'STEAM_COMPAT_APP_ID': '238960'}, None),
            ('run', 'run', 'Launcher.exe', {'SteamAppId': ''}, None),
            ('run', 'run', 'Launcher.exe', {'PROTON_CPU_TOPOLOGY': ''}, ''),
            ('run', 'run', 'Launcher.exe', {'PROTON_CPU_TOPOLOGY': '6'}, '6'),
            ('run', 'run', 'Launcher.exe', {'WINE_CPU_TOPOLOGY': '8'}, None),
            ('run', 'run', 'helper.sh', {}, None),
            ('run', 'getcompatpath', 'Launcher.exe', {}, None),
            ('replay', '230410', 'replayer', {}, None),
        ):
            with self.subTest(operation=operation, verb=verb, program=program, extra=extra):
                env = {'SteamAppId': '230410', 'PORTWYN_WARFRAME_CPU_TOPOLOGY': '1', **extra}
                env = {key: value for key, value in env.items() if value is not None}
                with patch.dict(policy.os.environ, env, clear=True), \
                        patch.object(policy.sys, 'argv', ['portwyn-steam-policy', operation, verb, program]), \
                        patch.object(policy.os, 'execve') as execve, \
                        patch.object(Path, 'read_text', return_value=''), \
                        patch.object(policy, 'windows_arguments', side_effect=lambda args, _: args):
                    policy.main()
                launched = execve.call_args.args[2]
                self.assertEqual(launched.get('PROTON_CPU_TOPOLOGY'), expected)
                self.assertEqual(launched.get('WINE_CPU_TOPOLOGY'), extra.get('WINE_CPU_TOPOLOGY'))

    def test_replay_from_the_system_copy_keeps_proton_runs_own_profile(self):
        # Run with Portwyn replays recorded shaders through /usr/local/bin, which
        # has no graphics-profile-env; the Steam tool directory has one.
        source = Path(policy.__file__).read_bytes()
        original_read_text = Path.read_text

        def read_text(path, *args, **kwargs):
            if str(path) == '/proc/cmdline':
                return 'portwyn.vulkan_lane=kosmickrisp'
            return original_read_text(path, *args, **kwargs)

        with tempfile.TemporaryDirectory() as directory:
            for steam_tool in (False, True):
                tool = Path(directory) / ('steam-compat' if steam_tool else 'bin')
                tool.mkdir()
                (tool / 'portwyn-steam-policy').write_bytes(source)
                (tool / 'steam-runtime-packages.json').write_bytes(
                    (Path(policy.__file__).resolve().parents[2] / 'config/steam-runtime-packages.json').read_bytes())
                (tool / 'portwyn-game-diagnostics').write_bytes(
                    Path(policy.__file__).with_name('portwyn-game-diagnostics').read_bytes())
                if steam_tool:
                    (tool / 'graphics-profile-env').write_text('')
                copy_loader = SourceFileLoader('steam_policy_copy', str(tool / 'portwyn-steam-policy'))
                copy = importlib.util.module_from_spec(importlib.util.spec_from_loader(copy_loader.name, copy_loader))
                copy_loader.exec_module(copy)
                with patch.object(copy.os, 'execve') as execve, \
                        patch.object(copy.sys, 'argv', ['portwyn-steam-policy', 'replay', 'exe-1', 'replayer']), \
                        patch.dict(copy.os.environ, {'PORTWYN_STEAM_TOOL_ROOT': '/usr/local/bin'}), \
                        patch.object(Path, 'read_text', read_text):
                    copy.main()
                environment = execve.call_args.args[2]
                if steam_tool:
                    self.assertEqual(environment['PORTWYN_STEAM_TOOL_ROOT'], str(tool.resolve()))
                else:
                    self.assertFalse('PORTWYN_STEAM_TOOL_ROOT' in environment,
                                     environment.get('PORTWYN_STEAM_TOOL_ROOT'))

    def test_linux_choice_honors_required_container_and_remove_returns_to_windows(self):
        from tools.tests.guest.test_steam_builds import metadata
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'Steam'
            path = root / 'appcache/appinfo.vdf'
            path.parent.mkdir(parents=True)
            path.write_bytes(metadata(41, mappings={
                '1': {'platform': 'linux', 'tool': 'SteamLinuxRuntime_sniper', 'priority': 101},
            }, appid=440))
            with patch.object(policy.subprocess, 'run') as process:
                process.return_value.returncode = 1
                policy.enforce(root, ('440', 'linux'))
                config = root / 'config/config.vdf'
                # Portwyn's tool keeps sniper and adds the app's own Settings.
                self.assertIn('"portwyn-linux-sniper"', config.read_text())
                before = config.read_bytes()
                policy.enforce(root)
                self.assertEqual(config.read_bytes(), before)
                # This native runtime override was made inside Steam, outside
                # the managed per-title list. Removal must still reset it.
                config.write_text(config.read_text().replace('portwyn-linux-sniper',
                                                             'steamlinuxruntime_sniper'))
                state = root.parent / 'linux-games.json'
                state.write_text(json.dumps(dict(schema_version=1, generation='a' * 32,
                                                installed=None, versions={})))
                with patch.object(policy, 'LINUX_GAMES', state):
                    policy.configure_linux_games(root)
                tree = policy.parse(config.read_text())
                for key in policy.PATH:
                    tree = policy.find(tree, key)[1]
                self.assertEqual(policy.find(policy.find(tree, '440')[1], 'name')[1], policy.TOOL)

    def test_linux_package_generation_keeps_overrides_and_removal_resets_all_native_games(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'Steam'
            settings = Path(temporary) / 'settings/linux-games.json'
            settings.parent.mkdir()
            provider = settings.parent / ('linux-games/versions/' + 'a' * 64) / 'graphics_provider.json'
            provider.parent.mkdir(parents=True)
            provider.write_text('{}')
            state = dict(schema_version=1, generation='b' * 32, installed='a' * 64,
                         versions={'380840': 'linux', '440': 'windows'})
            settings.write_text(json.dumps(state))
            with patch.object(policy, 'LINUX_GAMES', settings), patch.object(policy.subprocess, 'run') as process:
                process.return_value.returncode = 1
                policy.configure_linux_games(root)
                config = root / 'config/config.vdf'
                self.assertIn('"native"', config.read_text())
                # Later player changes survive the same acknowledged generation.
                policy.enforce(root, ('440', 'linux'))
                before = config.read_bytes()
                policy.configure_linux_games(root)
                self.assertEqual(config.read_bytes(), before)
                # Remove resets both managed and manually selected native games.
                state.update(generation='c' * 32, installed=None, versions={'380840': 'windows', '440': 'windows'})
                settings.write_text(json.dumps(state))
                policy.configure_linux_games(root)
                tree = policy.parse(config.read_text())
                for key in policy.PATH:
                    tree = policy.find(tree, key)[1]
                for appid in ('380840', '440'):
                    self.assertEqual(policy.find(policy.find(tree, appid)[1], 'name')[1], policy.TOOL)
                process.return_value.returncode = 0
                state.update(generation='d' * 32)
                settings.write_text(json.dumps(state))
                with self.assertRaisesRegex(ValueError, 'Steam must exit'):
                    policy.configure_linux_games(root)

    def test_reviewed_windows_arguments_preserve_user_options_and_exclude_linux(self):
        user = ['waitforexitandrun', '/games/tf_win64.exe', '-steam', '+foo', 'quoted option']
        self.assertEqual(policy.windows_arguments(user, {'SteamAppId': '440'}), [*user, '-insecure'])
        self.assertEqual(user[-1], 'quoted option')
        explicit = [*user, '-insecure']
        self.assertEqual(policy.windows_arguments(explicit, {'SteamAppId': '440'}), explicit)
        for arguments, env in ((user, {'SteamAppId': '380840'}),
                               (['run', '/games/tf_linux64', '-steam'], {'SteamAppId': '440'}),
                               (['getcompatpath', '/games/tf_win64.exe'], {'SteamAppId': '440'})):
            self.assertEqual(policy.windows_arguments(arguments, env), arguments)

    def test_relocated_steam_tool_loads_its_adjacent_package_catalogue(self):
        with tempfile.TemporaryDirectory() as temporary:
            tool = Path(temporary) / 'compat-tool'
            tool.mkdir()
            source = tool / 'portwyn-steam-policy'
            source.write_text(Path(loader.path).read_text())
            data = tool / 'steam-runtime-packages.json'
            data.write_text(json.dumps({'native': ['9999999'], 'library_only': []}))
            relocated_loader = SourceFileLoader('relocated_steam_policy', str(source))
            relocated = importlib.util.module_from_spec(
                importlib.util.spec_from_loader(relocated_loader.name, relocated_loader))
            relocated_loader.exec_module(relocated)
            self.assertEqual(relocated.NATIVE_TOOLS, {'9999999'})
            self.assertEqual(relocated._tools_file, data.resolve())

    def test_mapping_preserves_unrelated_bytes_and_other_app_metadata(self):
        text = '// untouched comment\n"InstallConfigStore" { "Software" { "Valve" { "Steam" {\n' \
            '"AccountSecret" "never logged"\n"CompatToolMapping" { "0" { "name" "other" } ' \
            '"2938050" { "name" "old" "config" "wined3d" "priority" "1" "extra" "kept" } ' \
            '"999" { "name" "uninstalled" } }\n"tail" "stay"\n} } } }\n'
        updated = policy.enforce_text(text, {'2938050', '2249600'})
        self.assertEqual(updated.split('"CompatToolMapping"')[0], text.split('"CompatToolMapping"')[0])
        self.assertEqual(updated.split('"tail"')[1], text.split('"tail"')[1])
        self.assertIn('"extra"\t"kept"', updated)
        self.assertIn('"name"\t"uninstalled"', updated)
        self.assertEqual(updated.count(policy.TOOL), 3)
        self.assertEqual(policy.enforce_text(updated, {'2938050', '2249600'}), updated)
        policy.parse(updated)

    def test_missing_nested_objects_and_invalid_config(self):
        for text in ('', '"InstallConfigStore" { "Other" "kept" }'):
            updated = policy.enforce_text(text, {'123'})
            policy.parse(updated)
            self.assertEqual(updated.count(policy.TOOL), 2)
        for text in ('"a" {', '"a" "x" "A" "y"', '"InstallConfigStore" "scalar"'):
            with self.assertRaises(ValueError):
                policy.enforce_text(text, {'123'})

    def test_a_cut_copy_or_a_full_disk_does_not_stop_steam(self):
        for write, expected in ((policy.os.fsync, 'installed=0'), (OSError(errno.ENOSPC, 'full'), 'disk-full')):
            with self.subTest(expected=expected), tempfile.TemporaryDirectory() as directory, \
                    patch.object(policy, 'steam_running', return_value=False), \
                    contextlib.redirect_stderr(io.StringIO()) as log:
                config = Path(directory) / 'config/config.vdf'
                config.parent.mkdir()
                config.write_bytes(b'// start\n')
                copy = config.with_name(
                    'config.vdf.portwyn-' + hashlib.sha256(b'// start\n').hexdigest() + '.bak')
                copy.touch()
                with patch.object(policy.os, 'fsync', side_effect=write):
                    policy.start_policy(Path(directory))
                self.assertIn(expected, log.getvalue())
                full = expected == 'disk-full'
                self.assertEqual(copy.read_bytes(), b'' if full else b'// start\n')
                self.assertEqual(config.read_bytes() == b'// start\n', full)
                self.assertEqual(len(list(config.parent.iterdir())), 2)

    def test_only_the_newest_three_config_copies_stay(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(policy, 'steam_running', return_value=False), patch('sys.stderr'):
            root = Path(directory)
            (root / 'config').mkdir()
            config = root / 'config/config.vdf'
            other = root / 'config/config.vdf.portwyn-link.bak'
            other.symlink_to(root / 'elsewhere')
            starts = [f'// start {number}\n' for number in range(6)]
            for number, text in enumerate(starts):
                config.write_text(text)
                policy.enforce(root)
                copy = config.with_name(
                    'config.vdf.portwyn-' + hashlib.sha256(text.encode()).hexdigest() + '.bak')
                if copy.exists():
                    os.utime(copy, (1000 + number, 1000 + number))
            copies = {path.read_text() for path in config.parent.glob('*.bak') if not path.is_symlink()}
            self.assertEqual(copies, set(starts[-3:]))
            self.assertTrue(other.is_symlink())

    def test_installed_external_library_and_atomic_backup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'Steam'
            external = Path(directory) / 'Library'
            (root / 'steamapps').mkdir(parents=True)
            (external / 'steamapps').mkdir(parents=True)
            (root / 'steamapps/appmanifest_2938050.acf').touch()
            (external / 'steamapps/appmanifest_2249600.acf').touch()
            (root / 'steamapps/libraryfolders.vdf').write_text('"libraryfolders" { "1" { "path" "' + str(external) + '" } }')
            self.assertEqual(policy.installed_ids(root), {'2938050', '2249600'})
            config = root / 'config/config.vdf'
            config.parent.mkdir()
            config.write_text('// retained\n')
            config.chmod(0o600)
            with patch.object(policy.subprocess, 'run') as run:
                run.return_value.returncode = 1
                policy.enforce(root)
                updated = config.read_bytes()
                policy.enforce(root)
                self.assertEqual(config.read_bytes(), updated)
                backup, = config.parent.glob('*.bak')
                self.assertEqual(backup.read_text(), '// retained\n')
                self.assertEqual(config.stat().st_mode & 0o777, 0o600)
                run.return_value.returncode = 0
                policy.enforce(root)
                self.assertEqual(config.read_bytes(), updated)
                config.unlink()
                config.symlink_to(backup)
                run.return_value.returncode = 1
                with self.assertRaises(ValueError):
                    policy.enforce(root)

    def test_malformed_title_is_skipped_without_losing_valid_title_settings(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            broken = root / 'steamapps/appmanifest_111.acf'
            broken_bytes = b'"AppState" { "name" "manifest-content-must-not-be-logged"'
            broken.write_bytes(broken_bytes)
            (root / 'steamapps/appmanifest_222.acf').write_text(
                '"AppState" { "appid" "222" "installdir" "Valid title" }')
            config = root / 'config/config.vdf'
            config.parent.mkdir()
            config.write_text('"InstallConfigStore" { "Software" { "Valve" { "Steam" {'
                              '"AccountSecret" "account-content-must-not-be-logged"'
                              '"CompatToolMapping" {'
                              '"111" { "name" "existing-tool" "config" "unchanged" }'
                              '"222" { "name" "' + policy.DIAGNOSTICS_TOOL + '" '
                              '"config" "saved-config" "priority" "250" "extra" "saved-setting" }'
                              '} "LaunchOptions" "saved-launch-options" } } } }')
            original = config.read_text()
            with patch.object(policy.subprocess, 'run') as run, patch('sys.stderr', new_callable=io.StringIO) as stderr:
                run.return_value.returncode = 1
                policy.enforce(root)
            warning = stderr.getvalue()
            self.assertEqual(warning.count('PORTWYN_STEAM_POLICY_SKIPPED_TITLE:'), 1)
            self.assertIn('appid=111:', warning)
            self.assertIn(str(broken), warning)
            self.assertIn('repair or restore this title manifest, then restart Steam', warning)
            self.assertIn(':installed=1', warning)
            self.assertNotIn('manifest-content-must-not-be-logged', warning)
            self.assertNotIn('account-content-must-not-be-logged', warning)
            self.assertEqual(broken.read_bytes(), broken_bytes)
            updated = config.read_text()
            self.assertIn('"LaunchOptions" "saved-launch-options"', updated)
            before, after = policy.parse(original), policy.parse(updated)
            for key in policy.PATH:
                before, after = policy.find(before, key)[1], policy.find(after, key)[1]
            fields = lambda tree, appid: [(key, value) for key, value, *_ in policy.find(tree, appid)[1]]
            self.assertEqual(fields(after, '222'), fields(before, '222'))
            self.assertEqual(fields(after, '111'), fields(before, '111'))
            self.assertEqual(policy.find(policy.find(after, '0')[1], 'name')[1], policy.TOOL)

    def test_malformed_global_config_still_prevents_policy_update(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            (root / 'steamapps/appmanifest_222.acf').write_text('"AppState" { "appid" "222" }')
            config = root / 'config/config.vdf'
            config.parent.mkdir()
            config.write_text('"unclosed-global-object" {')
            original = config.read_bytes()
            with patch.object(policy.subprocess, 'run') as run:
                run.return_value.returncode = 1
                with self.assertRaises(ValueError):
                    policy.enforce(root)
            self.assertEqual(config.read_bytes(), original)
            self.assertEqual(list(config.parent.glob('*.bak')), [])

    @contextlib.contextmanager
    def steam(self, running=False):
        """A Steam folder; the last call returns what configure() printed."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'Steam'
            (root / 'steamapps').mkdir(parents=True)
            (root / 'config').mkdir()
            missing = Path(directory) / 'share'

            def configure(running=running):
                with patch.object(policy.subprocess, 'run') as run, \
                        patch.object(policy, 'VERSION_REQUEST', missing / 'request.json'), \
                        patch.object(policy, 'VERSION_RESULT', missing / 'result.json'), \
                        patch.object(policy, 'LINUX_GAMES', Path(directory) / 'linux-games.json'), \
                        patch('sys.stderr', new_callable=io.StringIO) as stderr:
                    run.return_value.returncode = 0 if running else 1
                    policy.configure(root)
                return stderr.getvalue()
            yield root, root / 'config/config.vdf', configure

    def mapping(self, config):
        tree = policy.parse(config.read_text(errors='surrogateescape'))
        for key in policy.PATH:
            tree = policy.find(tree, key)[1]
        return {key: policy.find(value, 'name')[1] for key, value, *_ in tree}

    CONFIG = ('"InstallConfigStore"\n{\n"Software"\n{\n"Valve"\n{\n"Steam"\n{\n'
              '"Accounts" { "player" { "id" "1" } }\n}\n}\n}\n}\n').encode()

    def test_damaged_config_is_replaced_at_start(self):
        for name, damaged in dict(zeros=bytes(8192), cut=self.CONFIG[:90], garbage=b'\xff\xfe}{"',
                                  deep=b'a{' * 5000).items():
            with self.subTest(name=name), self.steam() as (root, config, configure):
                config.write_bytes(damaged)
                config.chmod(0o640)
                kept = config.with_name('config.vdf.damaged')
                outside = root.parent / 'outside'
                outside.write_text('untouched')
                kept.symlink_to(outside)
                printed = configure()
                self.assertEqual(self.mapping(config)['0'], policy.TOOL)
                self.assertEqual(config.stat().st_mode & 0o777, 0o640)
                if name == 'zeros':  # Nothing to read, and nothing saved to use.
                    self.assertTrue(kept.is_symlink())
                else:
                    self.assertIn('CONFIG_REPAIRED:source=empty', printed)
                    self.assertFalse(kept.is_symlink())
                    self.assertEqual(kept.read_bytes(), damaged)
                    self.assertEqual(kept.stat().st_mode & 0o777, 0o640)
                self.assertEqual(outside.read_text(), 'untouched')
                # A second damaged file replaces the first copy.
                config.write_bytes(b'"second" {')
                configure()
                self.assertEqual(kept.read_bytes(), b'"second" {')
                self.assertEqual([path.name for path in config.parent.iterdir()
                                  if path.name.startswith('.') or 'damaged' in path.name],
                                 ['config.vdf.damaged'])

    def test_damaged_config_comes_back_from_the_newest_good_copy(self):
        for damaged in (b'', bytes(4096), b'"InstallConfigStore" {'):
            with self.subTest(damaged=damaged[:8]), self.steam() as (root, config, configure):
                config.write_bytes(self.CONFIG)
                configure()  # Saves the file before adding the mapping.
                self.assertEqual(len(list(config.parent.glob('*.bak'))), 1)
                newer = self.CONFIG.replace(b'"1"', b'"2"')
                copy = lambda data: config.with_name(
                    'config.vdf.portwyn-' + hashlib.sha256(data).hexdigest() + '.bak')
                copy(newer).write_bytes(newer)
                # A cut copy, a copy of a damaged file and a link are no use.
                copy(b'cut').write_bytes(b'cu')
                copy(b'"x" {').write_bytes(b'"x" {')
                planted = root.parent / 'planted'
                planted.write_bytes(self.CONFIG.replace(b'player', b'intruder'))
                copy(planted.read_bytes()).symlink_to(planted)
                for age, data in ((9, self.CONFIG), (5, newer), (1, b'cut'), (1, b'"x" {')):
                    os.utime(copy(data), (time.time() - age,) * 2)
                config.write_bytes(damaged)
                self.assertIn('CONFIG_REPAIRED:source=saved-copy', configure())
                text = config.read_text()
                self.assertIn('"id" "2"', text)
                self.assertNotIn('intruder', text)
                self.assertEqual(self.mapping(config)['0'], policy.TOOL)

    def test_readable_config_is_never_replaced(self):
        zeros = self.CONFIG + bytes(300)
        latin = self.CONFIG.replace(b'player', b'caf\xe9')
        for data in (zeros, latin):
            with self.subTest(data=data[-8:]), self.steam() as (_, config, configure):
                config.write_bytes(data)
                self.assertNotIn('REPAIRED', configure())
                self.assertEqual(self.mapping(config)['0'], policy.TOOL)
                name = b'caf\xe9' if data is latin else b'player'
                self.assertIn(b'"Accounts" { "' + name + b'" { "id" "1" } }', config.read_bytes())
        # Steam may accept what the policy doesn't understand.
        for data in (b'"a" "1"\n"A" "2"\n', b'"InstallConfigStore" "text"\n'):
            with self.subTest(data=data), self.steam() as (_, config, configure):
                config.write_bytes(data)
                self.assertIn('PORTWYN_STEAM_POLICY_UNCHANGED:', configure())
                self.assertEqual(config.read_bytes(), data)
        with self.steam(running=True) as (_, config, configure):
            config.write_bytes(b'"cut" {')
            configure()
            self.assertEqual(config.read_bytes(), b'"cut" {')

    def test_games_on_other_drives_survive_a_damaged_library_list(self):
        with self.steam() as (root, config, configure):
            drive = root.parent / 'drive'
            (drive / 'steamapps').mkdir(parents=True)
            (root / 'steamapps/appmanifest_222.acf').write_text('"AppState" { "appid" "222" }')
            (drive / 'steamapps/appmanifest_333.acf').write_text('"AppState" { "appid" "333" }')
            lists = [root / 'steamapps/libraryfolders.vdf', root / 'config/libraryfolders.vdf']
            good = f'"libraryfolders" {{ "0" {{ "path" "{root}" }} "1" {{ "path" "{drive}" }} }}'
            lists[0].write_text(good)
            configure()
            self.assertIn('333', self.mapping(config))
            # A new game there while Steam's second list is still readable.
            (drive / 'steamapps/appmanifest_444.acf').write_text('"AppState" { "appid" "444" }')
            for damaged in (bytes(512), good.encode()[:-9]):
                lists[0].write_bytes(damaged)
                lists[1].write_text(good)
                configure()
                self.assertIn('444', self.mapping(config))
                self.assertEqual(lists[0].read_bytes(), damaged)
            (drive / 'steamapps/appmanifest_555.acf').write_text('"AppState" { "appid" "555" }')
            lists[1].write_bytes(b'"libraryfolders" {')
            self.assertIn('PORTWYN_STEAM_POLICY_SKIPPED_LIBRARIES:list=config', configure())
            self.assertLessEqual({'222', '333', '444'}, set(self.mapping(config)))
            self.assertNotIn('555', self.mapping(config))
            lists[0].write_text(good)  # Steam repaired it.
            configure()
            self.assertIn('555', self.mapping(config))

    def test_linux_games_change_stays_pending_and_steam_starts(self):
        state = dict(schema_version=1, generation='a' * 32, installed=None, versions={'440': 'windows'})
        with self.steam() as (root, config, configure):
            choice = root.parent / 'linux-games.json'
            receipt = root / 'config/portwyn-linux-games-receipt.json'
            for problem in (dict(state, installed='b' * 64), dict(state, versions={'440': 'linux'}),
                            dict(state, generation=7), 5, 'cut'):
                with self.subTest(problem=problem):
                    choice.write_text('{"schema' if problem == 'cut' else json.dumps(problem))
                    self.assertIn('PORTWYN_STEAM_POLICY_LINUX_GAMES_PENDING:', configure())
                    self.assertEqual(self.mapping(config)['0'], policy.TOOL)
                    self.assertFalse(receipt.exists())
                    with patch.object(policy, 'LINUX_GAMES', choice), \
                            patch.object(policy.sys, 'argv', ['policy', 'linux-games-env']), \
                            patch('sys.stdout', new_callable=io.StringIO) as stdout, \
                            patch('sys.stderr', new_callable=io.StringIO):
                        policy.main()
                    self.assertEqual(stdout.getvalue(), '')
            choice.write_text(json.dumps(state))
            self.assertIn('LINUX_GAMES_PENDING:Steam must exit', configure(running=True))
            self.assertFalse(receipt.exists())
            receipt.write_text('{"cut')
            self.assertNotIn('PENDING', configure())
            self.assertEqual(json.loads(receipt.read_text()), state)

    def test_environment_wrappers_cannot_select_a_translator(self):
        environment = dict(PROTON_USE_WINED3D='1', PROTON_DXVK_D3D8='0', WINEDLLOVERRIDES='d3d11=b',
                           PORTWYN_API_D3D11_PROFILE='dxmt', VN_PORTWYN_HOST_LANE='moltenvk',
                           LD_PRELOAD='bad.so', NPT_BACKEND='metal', NPT_D3D11_LIBRARY_PATH='/bad.so',
                           VKD3D_SHADER_CACHE_PATH='/shared', DXVK_STATE_CACHE_PATH='/shared',
                           PROTON_LOG='1', DXVK_HUD='fps', PROTON_NO_FSYNC='1',
                           STEAM_COMPAT_CONFIG='wined3d,nod3d11,nofsync')
        tuning = dict(DXVK_CONFIG='dxgi.customVendorId = 1002', DXVK_CONFIG_FILE='/game/dxvk.conf',
                      VKD3D_CONFIG='dxr', VKD3D_FEATURE_LEVEL='12_0', VN_DEBUG='init', NPT_DEBUG='profile')
        result = policy.sanitize(environment | tuning)
        notices = result.pop('PORTWYN_GRAPHICS_ROUTE_NOTICES')
        self.assertIn('requested=external-environment:actual=saved-route-policy', notices)
        self.assertIn('PORTWYN_GRAPHICS_USER_TUNING:variable=DXVK_CONFIG\n', notices)
        for name in ('PROTON_LOG', 'PROTON_NO_FSYNC'):
            self.assertIn(f'PORTWYN_GRAPHICS_USER_TUNING:variable={name}\n', notices)
        self.assertEqual(result, dict(PROTON_LOG='1', DXVK_HUD='fps', PROTON_NO_FSYNC='1',
                                      STEAM_COMPAT_CONFIG='nofsync', **tuning))

    def test_notices_name_only_what_the_player_set(self):
        runtime = Path(policy.__file__).parent
        session = dict(VN_PORTWYN_HOST_LANE='kosmickrisp', PORTWYN_API_D3D11_PROFILE='dxvk-kosmickrisp',
                       FEX_DISKCACHE='0', PROTON_LOG='0', GALLIUM_DRIVER='zink', VN_DEBUG='wsi', PORTWYN_VULKAN_LANE='kosmickrisp',
                       VK_DRIVER_FILES='/usr/share/vulkan/icd.d/virtio_icd.json')
        for name in ('portwyn-labwc-session', 'portwyn-desktop-session'):
            text = (runtime / name).read_text()
            start = text.index('PORTWYN_SESSION_GRAPHICS=$(')
            record = text[start:text.index('export PORTWYN_SESSION_GRAPHICS\n', start)]
            recorded = policy.subprocess.run(
                ['sh', '-c', record + 'printf %s "$PORTWYN_SESSION_GRAPHICS"'], check=True, text=True,
                stdout=policy.subprocess.PIPE, env=session | dict(PATH='/usr/bin:/bin', HOME='/h')).stdout
            self.assertNotIn('HOME=', recorded)
        steam = '/home/portwyn/.local/share/Steam'
        overrides = '/usr/lib/pressure-vessel/overrides'
        inherited = session | dict(
            PORTWYN_SESSION_GRAPHICS=recorded, STEAM_COMPAT_CLIENT_INSTALL_PATH=steam,
            VK_DRIVER_FILES=overrides + '/share/vulkan/icd.d/virtio_icd.json',
            VK_ICD_FILENAMES=overrides + '/share/vulkan/icd.d/virtio_icd.json',
            PORTWYN_STEAM_TOOL_ROOT='/opt/portwyn/steam-compat',
            LD_LIBRARY_PATH=f'{overrides}/lib/aarch64-linux-gnu:{steam}/steamrtarm64',
            LD_PRELOAD=f':{steam}/ubuntu12_64/gameoverlayrenderer.so')

        def notices(**player):
            with patch('sys.stderr', new_callable=io.StringIO):
                result = policy.sanitize(inherited | player)
            self.assertNotIn('PORTWYN_SESSION_GRAPHICS', result)
            self.assertFalse(set(result) & (set(session) - {'VN_DEBUG', 'FEX_DISKCACHE', 'PROTON_LOG'}))
            return result.get('PORTWYN_GRAPHICS_ROUTE_NOTICES', '')

        self.assertEqual(notices(), '')
        for key, value in dict(VN_PORTWYN_HOST_LANE='moltenvk', PROTON_USE_WINED3D='1',
                               LD_PRELOAD=inherited['LD_PRELOAD'] + ':/home/portwyn/mod.so',
                               LD_LIBRARY_PATH=steam + '/steamapps/common/Game/lib',
                               VK_DRIVER_FILES=overrides + '/share/vulkan/icd.d/lvp_icd.json').items():
            with self.subTest(key=key):
                text = notices(**{key: value})
                self.assertEqual(text.count('\n'), 1)
                self.assertIn(f':variable={key}:requested=external-environment:', text)
        for key in ('PROTON_LOG', 'PROTON_NO_FSYNC', 'WINEDEBUG', 'WINE_FULLSCREEN_INTEGER_SCALING',
                    'FEX_TSOENABLED', 'MANGOHUD', 'MANGOHUD_CONFIG', 'STRANGLE_FPS'):
            with self.subTest(key=key):
                self.assertEqual(notices(**{key: 'secret'}),
                                 f'PORTWYN_GRAPHICS_USER_TUNING:variable={key}\n')
        self.assertEqual(notices(PROTON_VERB='run', PROTON_EAC_RUNTIME='/eac'), '')
        self.assertEqual(notices(VN_DEBUG='init'), 'PORTWYN_GRAPHICS_USER_TUNING:variable=VN_DEBUG\n')
        self.assertEqual(notices(DXMT_LOG_LEVEL='debug'),
                         'PORTWYN_GRAPHICS_USER_TUNING:variable=DXMT_LOG_LEVEL:actual=unused:reason=not-read-by-linux\n')

    def test_frame_timeline_notice_names_its_source(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / 'portwyn/titles/42'
            config.mkdir(parents=True)
            (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, frame_timeline=True)))
            env = dict(HOME=directory, XDG_CONFIG_HOME=directory, STEAM_COMPAT_APP_ID='42', SteamAppId='42')
            for extra, value, source in (({}, '1', 'managed'),
                                         ({'PORTWYN_FRAME_TIMELINE': '0'}, '0', 'user-environment')):
                with patch('sys.stderr', new_callable=io.StringIO):
                    result = policy.title_config(env | extra)
                self.assertEqual(result['PORTWYN_FRAME_TIMELINE'], value)
                self.assertIn(f'variable=PORTWYN_FRAME_TIMELINE:source={source}',
                              result['PORTWYN_GRAPHICS_ROUTE_NOTICES'])

    def test_managed_title_configs_are_explicit_and_independent_of_game_cwd(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / 'config with spaces/portwyn/titles/230410'
            config.mkdir(parents=True)
            dxvk = config / 'warframe.conf'
            dxvk.write_text('dxgi.syncInterval = 1\n')
            (config / 'graphics.json').write_text(json.dumps(dict(
                schema_version=1, dxvk_config_file=dxvk.name, vkd3d_config='dxr,force_static_cbv')))
            tools = root / 'Steam/steamapps/common/Warframe/Tools'
            tools.mkdir(parents=True)
            (tools / 'dxvk.conf').write_text('wrong working-directory file\n')
            env = dict(HOME=str(root), XDG_CONFIG_HOME=str(root / 'config with spaces'),
                       STEAM_COMPAT_APP_ID='230410', SteamAppId='230410')
            previous = Path.cwd()
            try:
                os.chdir(tools)
                with patch('sys.stderr', new_callable=io.StringIO):
                    result = policy.title_config(env.copy())
                    unrelated = policy.title_config(dict(env, STEAM_COMPAT_APP_ID='7', SteamAppId='7'))
                    replay = policy.title_config(dict(env, STEAM_COMPAT_APP_ID='7', SteamAppId='7'), '230410')
            finally:
                os.chdir(previous)
            self.assertEqual(result['DXVK_CONFIG_FILE'], str(dxvk.resolve()))
            self.assertEqual(result['VKD3D_CONFIG'], 'dxr,force_static_cbv')
            self.assertEqual(replay['DXVK_CONFIG_FILE'], str(dxvk.resolve()))
            self.assertNotIn('DXVK_CONFIG_FILE', unrelated)
            self.assertNotIn('VKD3D_CONFIG', unrelated)
            for explicit in ('', '/deliberate/override.conf'):
                with patch('sys.stderr', new_callable=io.StringIO):
                    result = policy.title_config(dict(env, DXVK_CONFIG_FILE=explicit, VKD3D_CONFIG=''))
                self.assertEqual(result['DXVK_CONFIG_FILE'], explicit)
                self.assertEqual(result['VKD3D_CONFIG'], '')

    def test_drag_racing_c2_default_is_title_scoped_and_not_used_for_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(HOME=directory, STEAM_COMPAT_APP_ID='2249600', SteamAppId='2249600')
            result = policy.title_config(env.copy())
            self.assertEqual(result['JAVA_TOOL_OPTIONS'], '-XX:-TieredCompilation')
            self.assertNotIn('JAVA_TOOL_OPTIONS', env)
            self.assertFalse(any(key.startswith('FEX_') for key in result))
            for appid in ('7', '480', '22496000', ''):
                unrelated = dict(env, STEAM_COMPAT_APP_ID=appid, SteamAppId=appid)
                self.assertNotIn('JAVA_TOOL_OPTIONS', policy.title_config(unrelated))
            self.assertNotIn('JAVA_TOOL_OPTIONS', policy.title_config(env.copy(), '2249600'))
            with self.assertRaisesRegex(ValueError, 'app IDs disagree'):
                policy.title_config(dict(env, SteamAppId='7'))

    def test_explicit_java_launch_options_own_drag_racing_tuning(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(HOME=directory, STEAM_COMPAT_APP_ID='2249600')
            for key in ('JAVA_TOOL_OPTIONS', '_JAVA_OPTIONS', 'JDK_JAVA_OPTIONS'):
                for value in ('', '-Xint', '-Xmx2g -XX:+TieredCompilation'):
                    explicit = dict(env, **{key: value})
                    self.assertEqual(policy.title_config(explicit.copy()), explicit)
            config = Path(directory) / '.config/portwyn/titles/2249600'
            config.mkdir(parents=True)
            (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, keep_launcher=True)))
            result = policy.title_config(env.copy())
            self.assertEqual(result['JAVA_TOOL_OPTIONS'], '-XX:-TieredCompilation')
            self.assertEqual(result['PORTWYN_KEEP_LAUNCHER'], '1')

    def test_title_config_command_exports_drag_racing_default_to_the_shell(self):
        with tempfile.TemporaryDirectory() as directory:
            environment = dict(os.environ, HOME=directory, STEAM_COMPAT_APP_ID='2249600', SteamAppId='2249600')
            for key in ('JAVA_TOOL_OPTIONS', '_JAVA_OPTIONS', 'JDK_JAVA_OPTIONS', 'XDG_CONFIG_HOME'):
                environment.pop(key, None)
            command = subprocess.run([sys.executable, policy.__file__, 'title-config'],
                                     env=environment, capture_output=True, text=True, check=True)
            child = subprocess.run(['/bin/sh', '-c', command.stdout + '\nprintf "%s" "$JAVA_TOOL_OPTIONS"'],
                                   env=environment, capture_output=True, text=True, check=True)
            self.assertEqual(child.stdout, '-XX:-TieredCompilation')

    def test_keep_launcher_is_per_title_boolean_and_explicit_env_wins(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / '.config/portwyn/titles/12210'
            config.mkdir(parents=True)
            path = config / 'graphics.json'
            env = dict(HOME=str(root), STEAM_COMPAT_APP_ID='12210')
            for value in (True, False):
                path.write_text(json.dumps(dict(schema_version=1, keep_launcher=value)))
                result = policy.title_config(env.copy())
                self.assertEqual(result['PORTWYN_KEEP_LAUNCHER'], '1' if value else '0')
                self.assertNotIn('PORTWYN_KEEP_LAUNCHER', policy.title_config(
                    dict(env, STEAM_COMPAT_APP_ID='7')))
                explicit = policy.title_config(dict(env, PORTWYN_KEEP_LAUNCHER='0'))
                self.assertEqual(explicit['PORTWYN_KEEP_LAUNCHER'], '0')
            for invalid in ('true', 1, None):
                path.write_text(json.dumps(dict(schema_version=1, keep_launcher=invalid)))
                self.assert_ignored(env, 'keep_launcher')

    def test_game_tuning_is_per_title_and_respects_affinity_and_overrides(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / '.config/portwyn/titles/570'
            config.mkdir(parents=True)
            path = config / 'graphics.json'
            env = dict(HOME=directory, STEAM_COMPAT_APP_ID='570', VN_PORTWYN_DRAW_SKIP='0')
            cpu, cache = 'PROTON_CPU_TOPOLOGY', 'PORTWYN_VKD3D_STAGE_CACHE'
            path.write_text(json.dumps(dict(schema_version=1, four_cpu_limit=True, vkd3d_stage_cache=True)))
            with patch.object(os, 'sched_getaffinity', create=True, return_value={9, 2, 5, 3, 6}):
                tuned = policy.title_config(env.copy())
                self.assertEqual(tuned[cpu], '4:2,3,5,6')
                self.assertEqual(tuned[cache], '1')
                for untouched in (policy.title_config(dict(env, STEAM_COMPAT_APP_ID='7')),
                                  policy.title_config(dict(env, PORTWYN_STEAM_DRIVER_PROBE='1')),
                                  policy.title_config(env.copy(), '570')):
                    self.assertNotIn(cpu, untouched)
                    self.assertNotIn(cache, untouched)
                for value in ('', '6'):
                    self.assertNotIn(cpu, policy.title_config(dict(env, WINE_CPU_TOPOLOGY=value)))
                    self.assertEqual(policy.title_config(dict(env, PROTON_CPU_TOPOLOGY=value))[cpu], value)
                for value in ('', '0', 'trace'):
                    self.assertEqual(policy.title_config(dict(env, PORTWYN_VKD3D_STAGE_CACHE=value))[cache], value)
                path.write_text(json.dumps(dict(schema_version=1, four_cpu_limit=False, vkd3d_stage_cache=False)))
                self.assertNotIn(cpu, policy.title_config(env.copy()))
                self.assertEqual(policy.title_config(env.copy())[cache], '0')
            path.write_text(json.dumps(dict(schema_version=1, four_cpu_limit=True)))
            for cpus in ({0, 1}, {0, 1, 2, 3}):
                with patch.object(os, 'sched_getaffinity', create=True, return_value=cpus):
                    self.assertNotIn(cpu, policy.title_config(env.copy()))
            with patch.object(os, 'sched_getaffinity', create=True, side_effect=OSError):
                self.assertNotIn(cpu, policy.title_config(env.copy()))
            for key in ('four_cpu_limit', 'vkd3d_stage_cache'):
                for value in (1, 'true', None):
                    path.write_text(json.dumps({'schema_version': 1, key: value}))
                    self.assert_ignored(env, key)

    def test_frame_timeline_is_opt_in_title_local_and_skips_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / '.config/portwyn/titles/570'
            config.mkdir(parents=True)
            path = config / 'graphics.json'
            env = dict(HOME=str(root), STEAM_COMPAT_APP_ID='570')
            self.assertNotIn('PORTWYN_FRAME_TIMELINE', policy.title_config(env.copy()))
            for value in (True, False):
                path.write_text(json.dumps(dict(schema_version=1, frame_timeline=value)))
                self.assertEqual(policy.title_config(env.copy())['PORTWYN_FRAME_TIMELINE'], '1' if value else '0')
                self.assertEqual(policy.title_config(dict(env, PORTWYN_FRAME_TIMELINE='0'))['PORTWYN_FRAME_TIMELINE'], '0')
                self.assertNotIn('PORTWYN_FRAME_TIMELINE', policy.title_config(dict(env, STEAM_COMPAT_APP_ID='7')))
                self.assertNotIn('PORTWYN_FRAME_TIMELINE', policy.title_config(env.copy(), '570'))
            for value in ('true', 1, None):
                path.write_text(json.dumps(dict(schema_version=1, frame_timeline=value)))
                self.assert_ignored(env, 'frame_timeline')

    def assert_ignored(self, env, reason):
        # The app starts with none of the file applied, and the log says why.
        with patch('sys.stderr', new_callable=io.StringIO):
            result = policy.title_config(env.copy())
        notice = result.pop('PORTWYN_GRAPHICS_ROUTE_NOTICES')
        self.assertRegex(notice, 'PORTWYN_GRAPHICS_TITLE_CONFIG_IGNORED:.*' + reason)
        self.assertEqual(result, env)

    def test_bad_title_config_is_ignored_whole_and_never_treats_options_as_a_filename(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / '.config/portwyn/titles/230410'
            config.mkdir(parents=True)
            path = config / 'graphics.json'
            env = dict(HOME=str(root), STEAM_COMPAT_APP_ID='230410')
            for invalid in (
                    dict(schema_version=1, dxvk_config_file='missing.conf'),
                    dict(schema_version=1, dxvk_config_file='.'),
                    dict(schema_version=1, dxvk_config_file=''),
                    dict(schema_version=1, vkd3d_config=['dxr']),
                    dict(schema_version=True), dict(schema_version=2),
                    dict(schema_version=1, unsupported='x'), [],
                    dict(schema_version=1, keep_launcher=True, vkd3d_config=7)):
                with self.subTest(config=invalid):
                    path.write_text(json.dumps(invalid))
                    self.assert_ignored(env, '')
            for raw in (b'{', b'\xff', b' ' * 65537, b'[' * 60000):
                with self.subTest(raw=raw[:4]):
                    path.write_bytes(raw)
                    self.assert_ignored(env, '')
            path.unlink()
            path.mkdir()
            self.assert_ignored(env, 'not a regular file')
            path.rmdir()
            path.write_text(json.dumps(dict(schema_version=1, vkd3d_config='no_upload_hvv,dxr')))
            with patch('sys.stderr', new_callable=io.StringIO):
                result = policy.title_config(env.copy())
            self.assertEqual(result['VKD3D_CONFIG'], 'no_upload_hvv,dxr')
            with self.assertRaisesRegex(ValueError, 'app IDs disagree'):
                policy.title_config(dict(env, SteamAppId='7'))
            with self.assertRaisesRegex(ValueError, 'absolute'):
                policy.title_config(dict(env, XDG_CONFIG_HOME='relative'))

    def test_normal_launch_drops_msc_dumps_but_diagnostics_preserve_them(self):
        for extra, preserved in (({}, False), ({'PORTWYN_CRASH_DIAGNOSTICS': '0'}, False),
                                 ({'PORTWYN_CRASH_DIAGNOSTICS': '1'}, True),
                                 ({'PORTWYN_MSC_CAPTURE_SESSION': 'deliberate-capture'}, True)):
            with self.subTest(extra=extra), patch('sys.stderr', new_callable=io.StringIO):
                result = policy.sanitize(dict(PORTWYN_KK_MSC_DUMP_DIR='/private/dumps', **extra))
            self.assertEqual('PORTWYN_KK_MSC_DUMP_DIR' in result, preserved)
            self.assertNotIn('/private/dumps', result.get('PORTWYN_GRAPHICS_ROUTE_NOTICES', ''))

    def test_native_runtime_tools_are_not_reconfigured_as_windows_games(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            for appid in ('2938050', '4185400', '1493710'):
                (root / f'steamapps/appmanifest_{appid}.acf').write_text('"AppState" { "appid" "'+appid+'" }')
            self.assertEqual(policy.installed_ids(root), {'2938050'})
            self.assertEqual(policy.installed_ids(root, tools=True), {'4185400', '1493710'})
            text = '"InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {' \
                '"4185400" { "name" "'+policy.TOOL+'" } "1493710" { "name" "user-tool" } } } } } }'
            updated = policy.enforce_text(text, {'2938050'}, policy.NATIVE_TOOLS)
            self.assertIn('4185400', updated)
            self.assertIn('"name"\t"user-tool"', updated)
            self.assertEqual(updated.count(policy.TOOL), 2)  # global + game
            tree = policy.parse(updated)
            for key in policy.PATH:
                tree = policy.find(tree, key)[1]
            self.assertEqual(policy.find(policy.find(tree, '0')[1], 'priority')[1], '250')
            self.assertEqual(policy.find(policy.find(tree, '4185400')[1], 'name')[1], 'native')
            self.assertEqual(policy.find(policy.find(tree, '2938050')[1], 'priority')[1], '250')

    def test_a_games_diagnostics_choice_survives_and_is_undone_for_tools(self):
        text = '"InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {' \
            '"0" { "name" "'+policy.DIAGNOSTICS_TOOL+'" } ' \
            '"2231770" { "name" "'+policy.DIAGNOSTICS_TOOL+'" "config" "" "priority" "250" } ' \
            '"4185400" { "name" "'+policy.DIAGNOSTICS_TOOL+'" } } } } } }'
        updated = policy.enforce_text(text, {'2231770', '2738000'}, policy.NATIVE_TOOLS)
        tree = policy.parse(updated)
        for key in policy.PATH:
            tree = policy.find(tree, key)[1]
        name = lambda appid: policy.find(policy.find(tree, appid)[1], 'name')[1]
        self.assertEqual(name('2231770'), policy.DIAGNOSTICS_TOOL)
        self.assertEqual(name('2738000'), policy.TOOL)
        self.assertEqual(name('0'), policy.TOOL)  # never a session-wide default
        self.assertEqual(name('4185400'), 'native')
        self.assertEqual(policy.enforce_text(updated, {'2231770', '2738000'}, policy.NATIVE_TOOLS), updated)

    def test_windows_wildcard_preserves_player_choices_and_protects_dependencies(self):
        text = '"InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {' \
            '"380840" { "name" "native" "config" "saved" "priority" "250" } ' \
            '"440" { "name" "custom-proton" "config" "nofsync" "priority" "250" } ' \
            '"570" { "name" "native" "priority" "80" } ' \
            '"3127680" { "name" "native" "priority" "75" } } } } } }'
        updated = policy.enforce_text(text, {'380840', '440', '570'}, policy.NATIVE_TOOLS)
        tree = policy.parse(updated)
        for key in policy.PATH:
            tree = policy.find(tree, key)[1]
        entry = lambda appid, field: policy.find(policy.find(tree, appid)[1], field)[1]
        self.assertEqual(entry('0', 'priority'), '250')
        self.assertEqual(entry('380840', 'name'), 'native')
        self.assertEqual(entry('380840', 'config'), 'saved')
        self.assertEqual(entry('440', 'name'), 'custom-proton')
        self.assertEqual(entry('440', 'config'), 'nofsync')
        self.assertEqual(entry('570', 'name'), policy.TOOL)
        for appid in policy.NATIVE_TOOLS:
            self.assertEqual(entry(appid, 'name'), 'native')
            self.assertEqual(entry(appid, 'priority'), '250')
        self.assertEqual(policy.enforce_text(updated, {'380840', '440', '570'}, policy.NATIVE_TOOLS), updated)

    def test_removal_resets_portwyn_linux_tools_too(self):
        for name in ('portwyn-linux-scout', 'portwyn-linux-soldier', 'portwyn-linux-sniper'):
            self.assertIn(name, policy.NATIVE_RUNTIME_NAMES)
        self.assertEqual(set(policy.PORTWYN_LINUX_TOOLS), set(policy.NATIVE_RUNTIME_TOOLS))

    def test_offline_version_selection_survives_startup_and_rejects_running_steam(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(policy.subprocess, 'run') as run:
            root = Path(directory)
            run.return_value.returncode = 1
            for version, tool in (('linux', 'portwyn-linux-scout'), ('windows', policy.TOOL)):
                policy.enforce(root, ('380840', version))  # also works before install
                path = root / 'config/config.vdf'
                before = path.read_bytes()
                policy.enforce(root)
                self.assertEqual(path.read_bytes(), before)

                tree = policy.parse(before.decode())
                for key in policy.PATH:
                    tree = policy.find(tree, key)[1]
                self.assertEqual(policy.find(policy.find(tree, '380840')[1], 'name')[1], tool)
            run.return_value.returncode = 0
            with self.assertRaisesRegex(ValueError, 'quit Steam'):
                policy.enforce(root, ('380840', 'linux'))
            self.assertEqual(path.read_bytes(), before)
            run.return_value.returncode = 1
            for appid, version in (('0', 'linux'), ('../1', 'windows'), ('4294967296', 'linux'),
                                   ('4185400', 'windows'), ('228980', 'linux'), ('380840', 'macos')):
                with self.assertRaises(ValueError):
                    policy.enforce(root, (appid, version))
                self.assertEqual(path.read_bytes(), before)

    def test_windows_redistributables_are_neither_native_exceptions_nor_game_choices(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(policy.subprocess, 'run') as run:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            (root / 'steamapps/appmanifest_228980.acf').write_text(
                '"AppState" { "appid" "228980" "installdir" "Steamworks Shared" }')
            self.assertEqual(policy.installed_ids_by_kind(root), (set(), set()))
            run.return_value.returncode = 1
            policy.enforce(root)
            tree = policy.parse((root / 'config/config.vdf').read_text())
            for key in policy.PATH:
                tree = policy.find(tree, key)[1]
            self.assertIsNone(policy.find(tree, '228980'))
            self.assertEqual(policy.find(policy.find(tree, '0')[1], 'name')[1], policy.TOOL)

    def test_host_request_is_correlated_and_consumed_once_without_undoing_steam(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(policy.subprocess, 'run') as run:
            root = Path(directory) / 'Steam'
            request = Path(directory) / 'settings/steam-title-version.json'
            result = Path(directory) / 'logs/steam-title-version.json'
            request.parent.mkdir()
            body = dict(schema_version=1, request_id='a' * 32, app_id='380840', version='linux')
            request.write_text(json.dumps(body))
            run.return_value.returncode = 0
            with patch.object(policy, 'VERSION_REQUEST', request), patch.object(policy, 'VERSION_RESULT', result):
                policy.configure(root)
                self.assertFalse(result.exists())  # Running Steam leaves the request pending.
                run.return_value.returncode = 1
                policy.configure(root)
                self.assertEqual(json.loads(result.read_text()), dict(body, state='applied'))
                # A later per-title Steam choice must survive an unchanged host file.
                policy.enforce(root, ('380840', 'windows'))
                before = (root / 'config/config.vdf').read_bytes()
                result.unlink()  # Lost host result is exported again, not reapplied.
                policy.configure(root)
                self.assertEqual((root / 'config/config.vdf').read_bytes(), before)
                self.assertEqual(json.loads(result.read_text()), dict(body, state='applied'))
                body['version'] = 'windows'  # Reusing an ID with different content is rejected.
                request.write_text(json.dumps(body))
                policy.configure(root)
                self.assertEqual(json.loads(result.read_text())['state'], 'rejected')
                body.update(request_id='b' * 32, version='linux')
                request.write_text(json.dumps(body))
                policy.configure(root)
                self.assertEqual(json.loads(result.read_text()), dict(body, state='applied'))
                self.assertNotEqual((root / 'config/config.vdf').read_bytes(), before)

    def test_invalid_host_requests_cannot_change_title_selection_or_leak_content(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(policy.subprocess, 'run') as run:
            root = Path(directory) / 'Steam'
            request = Path(directory) / 'request.json'
            result = Path(directory) / 'result.json'
            run.return_value.returncode = 1
            policy.enforce(root)
            before = (root / 'config/config.vdf').read_bytes()
            with patch.object(policy, 'VERSION_REQUEST', request), patch.object(policy, 'VERSION_RESULT', result):
                for data in ('private-not-json', '[]', json.dumps(dict(
                        schema_version=True, request_id='a'*32, app_id='380840', version='linux')),
                        json.dumps(dict(schema_version=1, request_id='a'*32, app_id='4185400', version='windows'))):
                    request.write_text(data)
                    policy.configure(root)
                    self.assertEqual(json.loads(result.read_text())['state'], 'rejected')
                    self.assertNotIn('private-not-json', result.read_text())
                    self.assertEqual((root / 'config/config.vdf').read_bytes(), before)
                request.unlink()
                request.symlink_to(root / 'config/config.vdf')
                policy.configure(root)
                self.assertEqual(json.loads(result.read_text())['state'], 'rejected')
                self.assertEqual((root / 'config/config.vdf').read_bytes(), before)


if __name__ == '__main__':
    unittest.main()
