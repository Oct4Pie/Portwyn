"""Steam title route selection reads one host JSON snapshot at each launch."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import time
import tomllib
import unittest
from unittest import mock
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

ROOT = Path(__file__).resolve().parents[3]
HELPER = ROOT / 'guest/runtime/portwyn-title-routes'
MODULE = runpy.run_path(str(HELPER))


def snapshot_v3(profiles, titles=None, generation=1, lane='kosmickrisp', options=None):
    def states(selected):
        return {key: dict(state='selected' if value else 'unsupported',
                          requested=value or None,
                          **({} if value else {'reason': 'No supported route for this API'}))
                for key, value in selected.items()}
    complete = {'reported-gpu': 'actual', 'd3d12-shader-model-66': False,
                'd3d12-claimed-feature-level': 'actual'}
    complete.update(options or {})
    return dict(schema_version=3, generation=generation, lane=lane, profiles=profiles,
                route_states=states(profiles), compatibility_options=complete,
                titles={key: dict(value, route_states=states(value['profiles']))
                        for key, value in (titles or {}).items()})


class TitleRoutes(unittest.TestCase):
    def test_pipeline_overlap_defaults_and_explicit_title_off(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            snapshot['presentation_defaults'] = {'d3d12_overlap': True, 'present_wait': False}
            snapshot['presentation_apps'] = {'2231770': {'d3d12_overlap': False}}
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_VKD3D_OVERLAP'], '1')
            self.assertEqual(MODULE['selection'](path, '7')['VKD3D_SWAPCHAIN_LATENCY_FRAMES'], '2')
            for own in ('1', '3', ''):
                with mock.patch.dict(os.environ, VKD3D_SWAPCHAIN_LATENCY_FRAMES=own):
                    self.assertNotIn('VKD3D_SWAPCHAIN_LATENCY_FRAMES', MODULE['selection'](path, '7'))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_VENUS_PRESENT_WAIT'], 'false')
            self.assertEqual(MODULE['selection'](path, '2231770')['PORTWYN_VKD3D_OVERLAP'], '0')
            for invalid in [True, [], {'d3d12_overlap': 1}, {'unknown': True}]:
                snapshot['presentation_defaults'] = invalid
                path.write_text(json.dumps(snapshot))
                with self.assertRaises(ValueError):
                    MODULE['selection'](path, '7')

    def test_title_present_trace_exports_the_vkd3d_trace(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            snapshot['presentation_defaults'] = {'d3d12_overlap': True, 'present_wait': False}
            snapshot['presentation_apps'] = {
                '230410': {'d3d12_overlap': True, 'present_wait': True, 'present_trace': True}}
            path.write_text(json.dumps(snapshot))
            traced = MODULE['selection'](path, '230410')
            self.assertEqual(traced['PORTWYN_VENUS_PRESENT_WAIT'], 'true')
            self.assertEqual(traced['PORTWYN_VKD3D_PRESENT_TRACE'], '1')
            self.assertEqual(traced['VKD3D_DEBUG'], 'info')
            self.assertNotIn('PORTWYN_VKD3D_PRESENT_TRACE', MODULE['selection'](path, '7'))

    def test_generation_changes_the_selected_title_only(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            snapshot['frame_rate_limit_hz'] = 120
            for base in (30, 40, 60):
                snapshot['frame_generation_apps'] = {'7': base}
                path.write_text(json.dumps(snapshot))
                selected = MODULE['selection'](path, '7')
                self.assertEqual(selected['PORTWYN_FRAME_RATE_LIMIT'], str(base))
                self.assertIn(f'dxgi.maxFrameRate = {base}', selected['DXVK_CONFIG'])
                self.assertEqual(MODULE['selection'](path, '8')['PORTWYN_FRAME_RATE_LIMIT'], '120')
            for invalid in ([], {'7': 30.0}, {'7': 25}, {'7': True}):
                snapshot['frame_generation_apps'] = invalid
                path.write_text(json.dumps(snapshot))
                with self.assertRaises(ValueError):
                    MODULE['selection'](path, '7')

    def test_frame_rate_limit_exports_fixed_caps_display_rate_or_unlimited(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            path.write_text(json.dumps(snapshot))
            # Older hosts send no limit; nothing is exported.
            self.assertNotIn('PORTWYN_FRAME_RATE_LIMIT', MODULE['selection'](path, '7'))
            for limit in (30, 40, 60, 120, 0):
                snapshot['frame_rate_limit_hz'] = limit
                path.write_text(json.dumps(snapshot))
                exports = MODULE['selection'](path, '7')
                self.assertEqual(exports['PORTWYN_FRAME_RATE_LIMIT'], str(limit))
                config = exports.get('DXVK_CONFIG', '')
                if limit:
                    self.assertIn(f'dxgi.maxFrameRate = {limit}', config)
                    self.assertIn(f'd3d9.maxFrameRate = {limit}', config)
                else:
                    self.assertNotIn('maxFrameRate', config)
            snapshot['frame_rate_limit_hz'] = 120
            for automatic in (False, True):
                snapshot['frame_rate_limit_automatic'] = automatic
                path.write_text(json.dumps(snapshot))
                exports = MODULE['selection'](path, '7')
                self.assertEqual(exports.get('PORTWYN_FRAME_RATE_AUTO'), '1' if automatic else None)
            # A player's own DXVK key wins over the setting.
            snapshot['frame_rate_limit_hz'] = 60
            path.write_text(json.dumps(snapshot))
            with mock.patch.dict(os.environ, {'DXVK_CONFIG': 'dxgi.maxFrameRate = 144'}):
                config = MODULE['selection'](path, '7')['DXVK_CONFIG']
            self.assertIn('dxgi.maxFrameRate = 144', config)
            with mock.patch.dict(os.environ, {'DXVK_CONFIG': 'dxgi.maxFrameRate = 144'}):
                exports = MODULE['selection'](path, '7')
                self.assertNotIn('PORTWYN_FRAME_RATE_AUTO', exports)
                self.assertEqual(exports['PORTWYN_DXGI_FRAME_RATE'], 'player')
            with mock.patch.dict(os.environ, {'DXVK_CONFIG': 'd3d9.maxFrameRate = 144'}):
                self.assertNotIn('PORTWYN_DXGI_FRAME_RATE', MODULE['selection'](path, '7'))
            self.assertNotIn('dxgi.maxFrameRate = 60', config)
            for invalid in (-1, 481, 60.0, '60', True):
                snapshot['frame_rate_limit_hz'] = invalid
                path.write_text(json.dumps(snapshot))
                with self.assertRaises(ValueError):
                    MODULE['selection'](path, '7')

    def test_keys_in_the_games_dxvk_conf_win(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            snapshot.update(frame_rate_limit_hz=60, frame_rate_limit_automatic=True)
            path.write_text(json.dumps(snapshot))
            program = root / 'Game.exe'
            conf = root / 'dxvk.conf'
            library = 'dxvk.enableGraphicsPipelineLibrary'

            def config(environment=None):
                with mock.patch.dict(os.environ, environment or {}), contextlib.redirect_stderr(io.StringIO()):
                    exports = MODULE['selection'](path, '7', str(program))
                return MODULE['dxvk_config_keys'](exports['DXVK_CONFIG']), exports

            self.assertIn('dxgi.maxFrameRate', config()[0])
            conf.write_text(f'# d3d9.maxFrameRate = 30\r\ndxgi.maxFrameRate = 30\r\n[Game.exe]\r\n {library} = True\r\n')
            keys, exports = config()
            self.assertEqual(keys & {'dxgi.maxFrameRate', 'd3d9.maxFrameRate', library}, {'d3d9.maxFrameRate'})
            self.assertNotIn('PORTWYN_FRAME_RATE_AUTO', exports)
            self.assertEqual(exports['PORTWYN_DXGI_FRAME_RATE'], 'player')
            # The named file replaces the one beside the game, as in DXVK.
            named = root / 'named.conf'
            named.write_text('d3d9.maxFrameRate = 30\n')
            for name in (str(named), 'Z:' + str(named).replace('/', '\\'), 'named.conf'):
                keys = config({'DXVK_CONFIG_FILE': name})[0]
                self.assertEqual(keys & {'dxgi.maxFrameRate', 'd3d9.maxFrameRate'}, {'dxgi.maxFrameRate'})
            # Not a file, too large or unreadable: our settings stay.
            conf.write_text('dxgi.maxFrameRate = 30\n' + '#' * (256 * 1024))
            self.assertIn('dxgi.maxFrameRate', config()[0])
            conf.unlink()
            os.mkfifo(conf)
            self.assertIn('dxgi.maxFrameRate', config()[0])

    def test_reported_gpu_reaches_direct3d_8_and_9(self):
        config, notice = MODULE['reported_gpu_config']('10de:2484', None)
        self.assertEqual(notice, '10de:2484')
        for api in ('dxgi', 'd3d9'):
            self.assertIn(f'{api}.customVendorId = 10de', config)
            self.assertIn(f'{api}.customDeviceId = 2484', config)
        config, notice = MODULE['reported_gpu_config']('10de:2484', None, {'d3d9.customVendorId'})
        self.assertNotIn('d3d9.customVendorId', config)
        self.assertEqual(notice, '')

    def test_graphics_memory_is_left_to_the_driver_and_dxvk_game_profiles(self):
        # A generated key would override DXVK's built-in per-game limits.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            path.write_text(json.dumps(snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))))
            self.assertNotIn('dxgi.max', MODULE['selection'](path, '7').get('DXVK_CONFIG', ''))
            with mock.patch.dict(os.environ, {'DXVK_CONFIG': 'dxgi.maxDeviceMemory = 4096'}):
                self.assertIn('dxgi.maxDeviceMemory = 4096', MODULE['selection'](path, '7')['DXVK_CONFIG'])

    def test_presentation_policy_is_per_title_typed_and_clears_other_titles(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            snapshot = snapshot_v3(profiles)
            snapshot['presentation_apps'] = {'2231770': {'present_wait': True, 'd3d12_overlap': False}}
            path.write_text(json.dumps(snapshot))
            selected = MODULE['selection'](path, '2231770')
            self.assertEqual(selected['PORTWYN_VENUS_PRESENT_WAIT'], 'true')
            self.assertEqual(selected['PORTWYN_VKD3D_OVERLAP'], '0')
            self.assertEqual(selected['VKD3D_SWAPCHAIN_LATENCY_FRAMES'], '2')
            other = MODULE['selection'](path, '7')
            self.assertEqual(other['PORTWYN_VENUS_PRESENT_WAIT'], 'false')
            self.assertEqual(other['PORTWYN_VKD3D_OVERLAP'], '0')
            for invalid in [{'2231770': {'present_wait': 'true'}}, {'01': {}}, {'4294967296': {}},
                            {'7': {'unknown': False}}, []]:
                snapshot['presentation_apps'] = invalid
                path.write_text(json.dumps(snapshot))
                with self.assertRaises(ValueError):
                    MODULE['selection'](path, '2231770')

    def test_detroit_submit_serialization_is_per_title_on_both_lanes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            for lane in ('kosmickrisp', 'moltenvk'):
                profiles = dict.fromkeys(MODULE['KEYS'], '')
                profiles['PORTWYN_API_VULKAN_PROFILE'] = 'venus-' + lane
                path.write_text(json.dumps(snapshot_v3(profiles, lane=lane)))
                self.assertEqual(MODULE['selection'](path, '1224230')
                                 ['VN_PORTWYN_SERIALIZE_SUBMITS'], '1')
                self.assertNotIn('VN_PORTWYN_SERIALIZE_SUBMITS',
                                 MODULE['selection'](path, '3132990'))

    def test_dxvk_merge_preserves_explicit_keys_text_and_empty_opt_out(self):
        defaults = {'dxgi.customVendorId': '10de', 'dxgi.customDeviceId': '2484'}
        cases = [
            (None, 'dxgi.customVendorId = 10de; dxgi.customDeviceId = 2484'),
            ('', ''), (' \t', ' \t'),
            ('dxvk.hud = fps', 'dxgi.customVendorId = 10de; dxgi.customDeviceId = 2484; dxvk.hud = fps'),
            (' dxgi.customVendorId\t=1002; dxvk.hud=fps;',
             'dxgi.customDeviceId = 2484;  dxgi.customVendorId\t=1002; dxvk.hud=fps;'),
            ('dxgi.customDeviceId = ', 'dxgi.customVendorId = 10de; dxgi.customDeviceId = '),
            ('dxgi.customVendorId=1002; dxgi.customVendorId=8086; dxgi.customDeviceId=56a0',
             'dxgi.customVendorId=1002; dxgi.customVendorId=8086; dxgi.customDeviceId=56a0'),
            ('dxgi.customDeviceDesc="dxgi.customVendorId = fake"; # dxgi.customDeviceId = fake',
             'dxgi.customVendorId = 10de; dxgi.customDeviceId = 2484; '
             'dxgi.customDeviceDesc="dxgi.customVendorId = fake"; # dxgi.customDeviceId = fake'),
            ('[other.exe]; dxvk.hud=fps',
             'dxgi.customVendorId = 10de; dxgi.customDeviceId = 2484; [other.exe]; dxvk.hud=fps'),
            ('[other.exe]; dxgi.customVendorId=1002; dxgi.customDeviceId=73bf',
             'dxgi.customVendorId = 10de; dxgi.customDeviceId = 2484; '
             '[other.exe]; dxgi.customVendorId=1002; dxgi.customDeviceId=73bf'),
        ]
        for config, expected in cases:
            with self.subTest(config=config):
                merged = MODULE['merge_dxvk_config'](config, defaults)
                self.assertEqual(merged, expected)
                self.assertEqual(MODULE['merge_dxvk_config'](merged, defaults), merged)

    def test_replay_and_settings_keep_shared_cache_unless_measurement_is_explicit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            snapshot = snapshot_v3(profiles)
            snapshot['compilation_defaults'] = dict(faster_shader_preparation=True)
            path.write_text(json.dumps(snapshot))
            with mock.patch.dict(os.environ, XDG_CACHE_HOME=directory):
                # Model the outer launch even if the developer's environment
                # already contains an internal inherited marker.
                os.environ.pop('PORTWYN_COMPILE_CACHE_BASE', None)
                first = MODULE['selection'](path, 'exe-' + 'a' * 64)
                self.assertEqual(first['XDG_CACHE_HOME'], directory)
                with mock.patch.dict(os.environ, first):
                    second = MODULE['selection'](path, 'exe-' + 'a' * 64)
                    self.assertEqual(second['XDG_CACHE_HOME'], first['XDG_CACHE_HOME'])
                    self.assertEqual(second['PORTWYN_SHADER_CAPTURE_APPLICATION'], '*')
                    snapshot['compilation_defaults']['faster_shader_preparation'] = False
                    path.write_text(json.dumps(snapshot))
                    off = MODULE['selection'](path, 'exe-' + 'a' * 64)
                    self.assertEqual(Path(off['XDG_CACHE_HOME']).parent,
                                     Path(first['XDG_CACHE_HOME']).parent)
                    self.assertEqual(off['XDG_CACHE_HOME'], directory)
                with mock.patch.dict(os.environ, PORTWYN_COMPILE_CACHE_ISOLATED='1'):
                    isolated = MODULE['selection'](path, 'exe-' + 'a' * 64)
                    self.assertEqual(isolated['XDG_CACHE_HOME'], str(Path(directory) /
                        'portwyn-measurement-arms/fast-0-draw-off-gpl-off'))
                    with mock.patch.dict(os.environ, isolated):
                        self.assertEqual(MODULE['selection'](path, 'exe-' + 'a' * 64)
                                         ['XDG_CACHE_HOME'], isolated['XDG_CACHE_HOME'])

    def test_private_observation_does_not_require_the_mac_log_share(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            program = home / 'App.exe'
            program.write_bytes(b'fixture')
            title_id = MODULE['identity'](str(program), 'unknown')
            with mock.patch.object(Path, 'home', return_value=home):
                MODULE['observe'](str(program), title_id, home / 'no-share')
            record = home / '.local/share/portwyn/apps/observed' / (title_id + '.json')
            self.assertEqual(json.loads(record.read_text())['program'], str(program))

    def test_private_observation_failure_does_not_prevent_app_launch(self):
        with tempfile.TemporaryDirectory() as directory:
            program = str(Path(directory) / 'App.exe')
            unavailable = mock.Mock(side_effect=OSError('full disk'))
            title_id = MODULE['identity'](program, 'unknown')
            with mock.patch('runpy.run_path', return_value={'observe_program': unavailable}):
                with contextlib.redirect_stderr(io.StringIO()) as messages:
                    MODULE['observe'](program, title_id, Path(directory) / 'no-share')
            self.assertIn('PORTWYN_APP_OBSERVATION_UNAVAILABLE:OSError', messages.getvalue())

    def test_unwritable_mac_share_does_not_stop_a_game(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            share = home / 'share'
            share.mkdir()
            program = home / 'App.exe'
            program.write_bytes(b'fixture')
            title_id = MODULE['identity'](str(program), 'unknown')
            full = OSError(28, 'No space left on device')
            for call in ('mkdir', 'write_text', 'replace'):
                real = getattr(Path, call)

                def fail(path, *args, **kwargs):
                    if share in path.parents:
                        raise full
                    return real(path, *args, **kwargs)
                with self.subTest(call=call), mock.patch.object(Path, 'home', return_value=home), \
                        mock.patch.object(Path, call, fail), \
                        contextlib.redirect_stderr(io.StringIO()) as messages:
                    MODULE['observe'](str(program), title_id, share)
                    self.assertIn('PORTWYN_TITLE_OBSERVATION_UNAVAILABLE:OSError', messages.getvalue())
                    # A question that can't be asked counts as unanswered.
                    with self.assertRaises(MODULE['NoAnswer']):
                        MODULE['request_choice'](title_id, 'dxmt', '', 'd3d11', share, home, wait_seconds=0)

    def test_one_launch_choice_on_a_full_disk_keeps_the_saved_setting(self):
        with tempfile.TemporaryDirectory() as name, mock.patch.dict(os.environ, {'XDG_CACHE_HOME': name}):
            root = Path(name)
            choice = dict(token='unique', expires=time.time() + 60, profile='dxvk-kosmickrisp', api='D3D11')
            (root / 'route-once-steam-7.json').write_text(json.dumps(choice))
            profiles = {}
            with mock.patch.object(Path, 'touch', side_effect=OSError(28, 'No space left on device')), \
                    contextlib.redirect_stderr(io.StringIO()) as messages:
                self.assertFalse(MODULE['once'](profiles, root / 'snapshot', 'steam-7'))
            self.assertIn('PORTWYN_ROUTE_ONCE_UNAVAILABLE:OSError', messages.getvalue())
            self.assertEqual(profiles, {})

    def test_catalogue_defaults_and_four_independent_cache_arms(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            snapshot = snapshot_v3(profiles)
            snapshot['compilation_defaults'] = dict(faster_shader_preparation=True,
                warframe_skip_occlusion=True, cold_draws=dict(mode='skip-until-ready',
                wait_ms=10, repeated_targets_only=False, skip_occlusion=False))
            path.write_text(json.dumps(snapshot))
            default = MODULE['selection'](path, '231250')
            self.assertEqual(default['PORTWYN_FASTER_SHADER_PREPARATION'], '1')
            self.assertEqual(default['PORTWYN_COLD_DRAW_MODE'], 'skip-until-ready')
            self.assertEqual(default['PORTWYN_COLD_DRAW_SKIP_OCCLUSION'], '0')
            self.assertEqual(default['PORTWYN_SHADER_CAPTURE_APPLICATION'], '*')
            self.assertEqual(MODULE['selection'](path, '230410')['PORTWYN_COLD_DRAW_SKIP_OCCLUSION'], '1')
            arms = set()
            for fast in (False, True):
                for mode in ('off', 'skip-until-ready'):
                    title = dict(profiles=profiles, faster_shader_preparation=fast,
                                 cold_draws=dict(mode=mode))
                    snapshot['titles'] = snapshot_v3(profiles, {'231250': title})['titles']
                    path.write_text(json.dumps(snapshot))
                    selected = MODULE['selection'](path, '231250')
                    self.assertEqual(selected['PORTWYN_FASTER_SHADER_PREPARATION'], str(int(fast)))
                    self.assertEqual(selected['PORTWYN_COLD_DRAW_MODE'], mode)
                    self.assertEqual(selected['VN_PORTWYN_PIPELINE_CREATE'],
                                     'tracked' if fast or mode != 'off' else 'sync')
                    self.assertEqual(selected.get('VN_PORTWYN_PIPELINE_STATUS'),
                                     '1' if fast or mode != 'off' else None)
                    self.assertIn('dxvk.enableComputePipelineLibrary = ' + ('True' if fast else 'False'), selected['DXVK_CONFIG'])
                    self.assertTrue(selected['DXVK_CONFIG'].endswith('dxvk.enableGraphicsPipelineLibrary = False'))
                    arms.add(selected['XDG_CACHE_HOME'])
            self.assertEqual(len(arms), 1)

    def test_compute_at_load_is_per_app_and_keeps_gpl_off(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, compute_at_load=True, background_shaders=False)
            snapshot = snapshot_v3(profiles, {'230410': title})
            path.write_text(json.dumps(snapshot))
            with mock.patch.dict(os.environ, DXVK_CONFIG='dxvk.hud = fps'):
                selected = MODULE['selection'](path, '230410')
            self.assertIn('dxvk.enableComputePipelineLibrary = True', selected['DXVK_CONFIG'])
            self.assertIn('dxvk.enableGraphicsPipelineLibrary = False', selected['DXVK_CONFIG'])
            self.assertIn('dxvk.hud = fps', selected['DXVK_CONFIG'])
            self.assertEqual(selected['PORTWYN_COMPUTE_AT_LOAD'], '1')
            self.assertNotIn('PORTWYN_COMPUTE_AT_LOAD', MODULE['selection'](path, '7'))
            for value in [False, None]:
                snapshot['titles']['230410']['compute_at_load'] = value
                path.write_text(json.dumps(snapshot))
                selected = MODULE['selection'](path, '230410')
                if value is False:
                    self.assertIn('dxvk.enableComputePipelineLibrary = False', selected['DXVK_CONFIG'])
                else:
                    self.assertNotIn('enableComputePipelineLibrary', selected['DXVK_CONFIG'])
            snapshot['titles']['7'] = snapshot['titles'].pop('230410')
            snapshot['titles']['7']['compute_at_load'] = True
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_COMPUTE_AT_LOAD'], '1')
    def test_background_preparation_sets_the_real_dxvk_option_and_stays_per_title(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, background_shaders=True)
            snapshot = snapshot_v3(profiles, {'230410': title})
            path.write_text(json.dumps(snapshot))
            with mock.patch.dict(os.environ, DXVK_CONFIG='dxvk.hud = fps; dxvk.enableGraphicsPipelineLibrary = False'):
                selected = MODULE['selection'](path, '230410')
            # The player's explicit GPL choice wins over the title's On value.
            self.assertEqual(selected['DXVK_CONFIG'],
                             'dxvk.hud = fps; dxvk.enableGraphicsPipelineLibrary = False')
            self.assertIn('dxvk.hud = fps', selected['DXVK_CONFIG'])
            self.assertEqual(selected['DXVK_ENABLE_GRAPHICS_PIPELINE_LIBRARY'], '1')
            self.assertEqual(MODULE['selection'](path, '7')['DXVK_CONFIG'],
                             'dxvk.enableGraphicsPipelineLibrary = False')
            snapshot['titles'] = {}
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '230410')['DXVK_CONFIG'],
                             'dxvk.enableGraphicsPipelineLibrary = False')
            snapshot['titles'] = {'7': snapshot_v3(profiles, {'7': title})['titles']['7']}
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_BACKGROUND_SHADER_MODE'], 'on')

    def test_cold_draws_are_per_app_and_do_not_leak_to_another_title(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, cold_draws=dict(mode='bounded', wait_ms=10, repeated_targets_only=True, skip_occlusion=True))
            snapshot = snapshot_v3(profiles, {'230410': title})
            path.write_text(json.dumps(snapshot))
            selected = MODULE['selection'](path, '230410')
            self.assertEqual(selected['VN_PORTWYN_DRAW_SKIP'], '1')
            self.assertEqual(selected['PORTWYN_COLD_DRAW_MIN_FRAMES'], '2')
            self.assertEqual(selected['PORTWYN_COLD_DRAW_SKIP_OCCLUSION'], '1')
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_COLD_DRAW_SKIP_OCCLUSION'], '0')
            self.assertEqual(MODULE['selection'](path, '7')['VN_PORTWYN_DRAW_SKIP'], '0')
            snapshot['titles']['7'] = snapshot['titles'].pop('230410')
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_COLD_DRAW_SKIP_OCCLUSION'], '1')
    def test_external_frame_limiters_suppress_dxvk_defaults_including_zero(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            snapshot = snapshot_v3(dict.fromkeys(MODULE['KEYS'], ''))
            snapshot['frame_rate_limit_hz'] = 60
            path.write_text(json.dumps(snapshot))
            for override in ({'MANGOHUD_FPS_LIMIT': '30'}, {'MANGOHUD_FPS_LIMIT': '0'},
                             {'STRANGLE_FPS': '45'}, {'MANGOHUD_CONFIG': 'no_display,fps_limit=30'},
                             {'MANGOHUD_CONFIG': 'fps_limit=0,no_display'}):
                with mock.patch.dict(os.environ, override):
                    result = MODULE['selection'](path, '7')
                self.assertNotIn('maxFrameRate', result.get('DXVK_CONFIG', ''))
                self.assertEqual(result['PORTWYN_FRAME_RATE_LIMIT'], '60')

    def test_auto_preparation_sets_dxvk_auto_per_app(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, background_shaders=True, background_shader_mode='auto')
            snapshot = snapshot_v3(profiles, {'230410': title})
            path.write_text(json.dumps(snapshot))
            selected = MODULE['selection'](path, '230410')
            self.assertTrue(selected['DXVK_CONFIG'].endswith('dxvk.enableGraphicsPipelineLibrary = Auto'))
            self.assertEqual(selected['PORTWYN_BACKGROUND_SHADER_MODE'], 'auto')
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_BACKGROUND_SHADER_MODE'], 'off')
            snapshot['titles']['7'] = snapshot['titles'].pop('230410')
            path.write_text(json.dumps(snapshot))
            self.assertEqual(MODULE['selection'](path, '7')['PORTWYN_BACKGROUND_SHADER_MODE'], 'auto')
    def test_rejected_standalone_launch_keeps_its_title_identity(self):
        env = MODULE['rejection_environment']('/games/Example.exe', 'unknown')
        self.assertEqual(env['PORTWYN_ROUTE_TITLE_ID'], MODULE['identity']('/games/Example.exe', 'unknown'))
        self.assertEqual(env['PORTWYN_STEAM_ROUTE_NOTICE_PROGRAM'], 'Example.exe')
        self.assertEqual(env['PORTWYN_STEAM_ROUTE_NOTICE_APPID'], env['PORTWYN_ROUTE_TITLE_ID'])
        self.assertRegex(env['PORTWYN_STEAM_ROUTE_NOTICE_ID'], r'^[0-9a-f]{32}$')

    def test_shared_vulkan_device_changes_ask_each_observed_api(self):
        profiles = dict(PORTWYN_API_D3D11_PROFILE='dxvk-kosmickrisp', PORTWYN_API_D3D9_PROFILE='dxvk-moltenvk', PORTWYN_API_VULKAN_PROFILE='vulkan-software')
        choose = mock.Mock(side_effect=lambda _title, _current, alternate, *_args, **_kwargs: alternate)
        with mock.patch('runpy.run_path', return_value={'detect': lambda *_: {'d3d11', 'd3d9', 'vulkan'}}), mock.patch.dict(MODULE['launch_gate'].__globals__, {'request_choice': choose}):
            MODULE['launch_gate'](profiles, 'game.exe', 'steam-480')
        self.assertEqual([(call.args[3], call.args[2]) for call in choose.call_args_list], [('d3d9', 'dxvk-kosmickrisp'), ('vulkan', 'venus-kosmickrisp')])

    def test_every_affected_shared_api_requires_its_own_consent(self):
        cases = [
            ({'d3d11', 'd3d12'}, 'dxvk-moltenvk', 'dxvk-kosmickrisp', 'vkd3d-proton-kosmickrisp', [('d3d11', 'dxvk-kosmickrisp')]),
            ({'d3d10', 'd3d11'}, 'dxvk-kosmickrisp', 'wined3d-llvmpipe', '', [('d3d10', 'dxvk-kosmickrisp')]),
            ({'d3d10', 'd3d11', 'd3d12'}, 'dxmt', 'wined3d-llvmpipe', 'vkd3d-proton-kosmickrisp', [('d3d11', 'dxvk-kosmickrisp'), ('d3d10', 'dxvk-kosmickrisp')]),
            ({'d3d11', 'd3d12'}, 'dxvk-kosmickrisp', '', 'vkd3d-proton-kosmickrisp', []),
        ]
        for apis, p11, p10, p12, expected in cases:
            with self.subTest(apis=apis, p11=p11, p10=p10):
                profiles = dict(PORTWYN_API_D3D11_PROFILE=p11, PORTWYN_API_D3D10_PROFILE=p10, PORTWYN_API_D3D12_PROFILE=p12)
                choose = mock.Mock(side_effect=lambda _title, _current, alternate, *_args, **_kwargs: alternate)
                with mock.patch('runpy.run_path', return_value={'detect': lambda *_: apis}), mock.patch.dict(MODULE['launch_gate'].__globals__, {'request_choice': choose}):
                    MODULE['launch_gate'](profiles, 'game.exe', 'steam-480')
                self.assertEqual([(call.args[3], call.args[2]) for call in choose.call_args_list], expected)

    def test_native_wine_d3d12_requires_a_wined3d_alternative(self):
        for lane in ('kosmickrisp', 'moltenvk', 'lavapipe'):
            profiles = dict(PORTWYN_API_D3D11_PROFILE='dxmt', PORTWYN_API_D3D12_PROFILE='wine-vkd3d-' + lane)
            expected = 'wined3d-llvmpipe' if lane == 'lavapipe' else 'wined3d-zink-' + lane
            choose = mock.Mock(side_effect=lambda _title, _current, alternate, *_args, **_kwargs: alternate)
            with mock.patch('runpy.run_path', return_value={'detect': lambda *_: {'d3d11', 'd3d12'}}), mock.patch.dict(MODULE['launch_gate'].__globals__, {'request_choice': choose}):
                MODULE['launch_gate'](profiles, 'game.exe', 'steam-480')
            self.assertEqual(choose.call_args.args[2], expected)
            self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], expected)

    def test_a_choice_this_session_has_no_transport_for_is_unavailable(self):
        def gate(session, **profiles):
            with tempfile.TemporaryDirectory() as directory:
                snapshot = Path(directory) / 'graphics-title-routes.json'
                snapshot.write_text(json.dumps({} if session is None else {'boot_transports': session}))
                with contextlib.redirect_stderr(io.StringIO()) as log:
                    MODULE['session_gate'](profiles, snapshot)
                return profiles, log.getvalue()
        dxmt = dict(PORTWYN_API_D3D11_PROFILE='dxmt', PORTWYN_API_D3D11_STATE='selected',
                    PORTWYN_API_D3D9_PROFILE='dxvk-kosmickrisp', PORTWYN_API_D3D8_PROFILE='wined3d-llvmpipe',
                    PORTWYN_ACK_D3D11='dxmt', PORTWYN_ROUTE_KEEP_D3D11='1')
        for session in (['neptune', 'venus'], None):  # None: published by an older Portwyn.
            self.assertEqual(gate(session, **dxmt), (dxmt, ''))
        profiles, log = gate(['venus'], **dxmt)
        self.assertEqual(profiles, dict(
            PORTWYN_API_D3D11_PROFILE='', PORTWYN_API_D3D11_STATE='unavailable', PORTWYN_API_D3D11_REQUESTED='dxmt',
            PORTWYN_API_D3D9_PROFILE='dxvk-kosmickrisp', PORTWYN_API_D3D8_PROFILE='wined3d-llvmpipe'))
        self.assertIn('api=D3D11:requested=dxmt:source=session:reason=no-neptune-until-restart', log)
        # The Mac then offers a setting that works now.
        ask = mock.Mock(return_value='dxvk-kosmickrisp')
        with mock.patch.dict(MODULE['unavailable_route_gate'].__globals__, {'request_choice': ask}):
            MODULE['unavailable_route_gate'](profiles, 'steam-480', {'d3d11'})
        self.assertEqual(ask.call_args.args[:4], ('steam-480', 'dxmt', '', 'd3d11'))
        self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], 'dxvk-kosmickrisp')
        with self.assertRaises(ValueError):
            gate('venus', **dxmt)

    def test_every_catalogue_profile_has_the_right_session_transport(self):
        catalogue = tomllib.loads((ROOT / 'config/graphics-catalogue.toml').read_text())
        for stack in catalogue['stacks']:
            expected = None if stack['transport'] == 'mesa-software' else stack['transport']
            self.assertEqual(MODULE['session_transport'](stack['graphics_profile']), expected, stack['id'])

    def test_a_one_launch_choice_is_checked_against_the_session(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            snapshot = root / 'graphics-title-routes.json'
            program = root / 'setup.exe'  # Nobody is asked about an installer.
            program.write_bytes(b'MZ')
            for session, profile in ((['venus'], 'dxvk-kosmickrisp'), (['neptune', 'venus'], 'dxmt')):
                profiles = dict.fromkeys(MODULE['KEYS'], 'dxvk-kosmickrisp')
                snapshot.write_text(json.dumps(snapshot_v3(profiles) | {'boot_transports': session}))
                (root / 'route-once-steam-480.json').write_text(json.dumps(dict(
                    token=f'token-{profile}', expires=time.time() + 60, profile='dxmt', api='D3D11')))
                result = subprocess.run(
                    [sys.executable, str(HELPER), str(snapshot), '480', str(program)], capture_output=True, text=True,
                    env=dict(os.environ, HOME=directory, XDG_CACHE_HOME=str(root / 'cache')), timeout=60)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f'export PORTWYN_API_D3D11_PROFILE={profile}\n', result.stdout)
                self.assertNotIn('=unavailable', result.stdout)
            # A game is asked about. With no Mac to answer, it doesn't start.
            program = root / 'game.exe'
            program.write_bytes(b'MZ')
            snapshot.write_text(json.dumps(snapshot_v3(profiles) | {'boot_transports': ['venus']}))
            (root / 'route-once-steam-480.json').write_text(json.dumps(dict(
                token='token-game', expires=time.time() + 60, profile='dxmt', api='D3D11')))
            result = subprocess.run(
                [sys.executable, str(HELPER), str(snapshot), '480', str(program)], capture_output=True, text=True,
                env=dict(os.environ, HOME=directory, XDG_CACHE_HOME=str(root / 'cache'), PORTWYN_GAME_API='d3d11'), timeout=60)
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn('no-neptune-until-restart', result.stderr)
            self.assertIn('PORTWYN_GAME_PROFILE_REJECTED', result.stderr)

    def test_unavailable_route_asks_and_never_substitutes_on_keep(self):
        for answer in ('dxvk-kosmickrisp', ''):
            profiles = dict(PORTWYN_API_D3D11_PROFILE='', PORTWYN_API_D3D11_STATE='unavailable', PORTWYN_API_D3D11_REQUESTED='dxmt')
            with mock.patch.dict(MODULE['unavailable_route_gate'].__globals__, {'request_choice': mock.Mock(return_value=answer)}):
                before = dict(profiles)
                for used in (set(), {'d3d12'}):  # The game doesn't use it: no question.
                    MODULE['unavailable_route_gate'](profiles, 'steam-480', used)
                    self.assertEqual(profiles, before)
                if answer:
                    MODULE['unavailable_route_gate'](profiles, 'steam-480', {'d3d11'})
                    self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], answer)
                else:
                    with self.assertRaises(ValueError):
                        MODULE['unavailable_route_gate'](profiles, 'steam-480', {'d3d11'})
                    self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], '')

    def test_failed_route_question_without_answer_keeps_the_route_and_launches(self):
        with tempfile.TemporaryDirectory() as directory:
            snapshot = Path(directory) / 'graphics-title-routes.json'
            snapshot.write_text(json.dumps({'failed_routes': {'steam-2738000': {'D3D12': ['vkd3d-proton-kosmickrisp']}}}))
            profiles = {'PORTWYN_API_D3D12_PROFILE': 'vkd3d-proton-kosmickrisp'}
            unanswered = mock.Mock(side_effect=MODULE['NoAnswer']('No answer received.'))
            with mock.patch.dict(MODULE['failed_route_gate'].__globals__, {'request_choice': unanswered}):
                MODULE['failed_route_gate'](profiles, snapshot, 'steam-2738000')
            self.assertEqual(profiles['PORTWYN_API_D3D12_PROFILE'], 'vkd3d-proton-kosmickrisp')
            self.assertNotIn('PORTWYN_API_D3D12_STATE', profiles)
            unanswered.assert_called_once()
            # Unavailable routes still stop: they cannot run as requested.
            self.assertTrue(issubclass(MODULE['NoAnswer'], ValueError))

    def test_failed_route_question_needs_a_program_that_uses_only_that_api(self):
        settings = dict(D3D8='dxvk-kosmickrisp', D3D9='dxvk-kosmickrisp', VULKAN='venus-kosmickrisp',
                        OPENGL='wined3d-zink-kosmickrisp', D3D12='vkd3d-proton-kosmickrisp')
        cases = [
            ('D3D8', {'d3d8'}, True), ('D3D8', set(), True), ('D3D8', {'d3d8', 'opengl'}, False),
            ('D3D9', {'d3d9'}, True), ('D3D9', set(), True), ('D3D9', {'d3d9', 'opengl'}, False),
            ('VULKAN', {'vulkan'}, True), ('VULKAN', set(), False), ('VULKAN', {'vulkan', 'opengl'}, False),
            ('OPENGL', {'opengl'}, True), ('OPENGL', set(), False), ('OPENGL', {'d3d9'}, False),
            ('D3D12', {'d3d12', 'd3d11'}, True), ('D3D12', set(), True),
        ]
        for api, used, asks in cases:
            with self.subTest(api=api, used=used), tempfile.TemporaryDirectory() as directory:
                snapshot = Path(directory) / 'graphics-title-routes.json'
                snapshot.write_text(json.dumps({'failed_routes': {'steam-480': {api: [settings[api]]}}}))
                profiles = {'PORTWYN_API_' + key + '_PROFILE': value for key, value in settings.items()}
                ask = mock.Mock(return_value='another-option')
                with mock.patch.dict(MODULE['failed_route_gate'].__globals__, {'request_choice': ask}):
                    MODULE['failed_route_gate'](profiles, snapshot, 'steam-480', used=used)
                self.assertEqual(ask.called, asks)
                self.assertEqual(profiles['PORTWYN_API_' + api + '_PROFILE'], 'another-option' if asks else settings[api])
                if asks:
                    self.assertEqual(ask.call_args.args[3], api.lower())

    def test_mixed_api_gate_switch_keep_and_no_host_answer(self):
        for answer in (b'S', b'K', None):
            with self.subTest(answer=answer), tempfile.TemporaryDirectory() as name:
                root = Path(name)
                settings = root / 'settings'
                settings.mkdir()
                profiles = dict(PORTWYN_API_D3D11_PROFILE='dxmt', PORTWYN_API_D3D12_PROFILE='vkd3d-proton-kosmickrisp')
                def reply(_delay):
                    token = next((root / 'route-prompts').glob('*.json')).stem
                    (settings / ('route-answer-' + token)).write_bytes(answer)
                with mock.patch('runpy.run_path', return_value={'detect': lambda *_: {'d3d11', 'd3d12'}}):
                    if answer == b'S':
                        MODULE['launch_gate'](profiles, 'game.exe', 'steam-480', root, settings, sleep=reply)
                        self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], 'dxvk-kosmickrisp')
                    else:
                        with self.assertRaises(ValueError):
                            MODULE['launch_gate'](profiles, 'game.exe', 'steam-480', root, settings, sleep=reply, wait_seconds=0 if answer is None else 1)
                        self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], 'dxmt')

    def test_executable_identity_survives_updates_and_once_is_consumed(self):
        with tempfile.TemporaryDirectory() as name, mock.patch.dict(os.environ, {'XDG_CACHE_HOME': name}):
            root = Path(name)
            program = root / 'game.exe'
            program.write_bytes(b'old')
            title = MODULE['identity'](program, '')
            program.write_bytes(b'updated')
            self.assertEqual(MODULE['identity'](program, ''), title)
            self.assertNotEqual(MODULE['identity'](root / 'another.exe', ''), title)
            choice = dict(token='unique', expires=__import__('time').time() + 60, profile='dxvk-kosmickrisp', api='D3D11')
            (root / ('route-once-' + title + '.json')).write_text(json.dumps(choice))
            profiles = {}
            self.assertTrue(MODULE['once'](profiles, root / 'snapshot', title))
            self.assertEqual(profiles['PORTWYN_API_D3D11_PROFILE'], 'dxvk-kosmickrisp')
            self.assertFalse(MODULE['once']({}, root / 'snapshot', title))

    def test_complete_generation_includes_global_options_title_overrides_and_denials(self):
        profiles = dict.fromkeys(MODULE['KEYS'], '')
        profiles['PORTWYN_API_D3D11_PROFILE'] = 'dxvk-moltenvk'
        title = dict(profiles=dict(profiles, PORTWYN_API_D3D11_PROFILE='dxmt'),
                     compatibility_options={'reported-gpu': 'actual'})
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            path.write_text(json.dumps(snapshot_v3(
                profiles, {'7': title}, generation=8, lane='moltenvk',
                options={'reported-gpu': 'amd-rx-6800', 'd3d12-shader-model-66': True})))
            diagnostics = io.StringIO()
            with contextlib.redirect_stderr(diagnostics):
                global_policy = MODULE['selection'](path, '')
                title_policy = MODULE['selection'](path, '7')
            self.assertEqual(global_policy['PORTWYN_GRAPHICS_POLICY_GENERATION'], '8')
            self.assertEqual(global_policy['PORTWYN_VULKAN_LANE'], 'moltenvk')
            self.assertEqual(global_policy['PORTWYN_TITLE_REPORTED_GPU'], '1002:73bf')
            self.assertEqual(title_policy['PORTWYN_TITLE_REPORTED_GPU'], '')
            self.assertEqual(title_policy['PORTWYN_TITLE_D3D12_SHADER_MODEL'], '6_6')
            self.assertEqual(title_policy['PORTWYN_API_D3D11_PROFILE'], 'dxmt')
            for api in ('D3D8', 'D3D9', 'D3D10'):
                self.assertEqual(title_policy[f'PORTWYN_API_{api}_PROFILE'], '')
                self.assertEqual(title_policy[f'PORTWYN_API_{api}_STATE'], 'unsupported')
            self.assertIn('No supported route for this API', diagnostics.getvalue())

    def test_title_dxmt_opt_in_preserves_the_coherent_d3d12_import_route(self):
        profiles = dict.fromkeys(MODULE['KEYS'], '')
        profiles.update(PORTWYN_API_D3D11_PROFILE='dxvk-kosmickrisp',
                        PORTWYN_API_D3D10_PROFILE='dxvk-kosmickrisp',
                        PORTWYN_API_D3D12_PROFILE='vkd3d-proton-kosmickrisp')
        title = dict(profiles=dict(profiles, PORTWYN_API_D3D11_PROFILE='dxmt'))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'routes.json'
            path.write_text(json.dumps(snapshot_v3(profiles, {'230410': title})))
            with contextlib.redirect_stderr(io.StringIO()):
                chosen = MODULE['selection'](path, '230410')
                other = MODULE['selection'](path, '7')
            self.assertEqual(chosen['PORTWYN_API_D3D11_PROFILE'], 'dxmt')
            self.assertEqual(other['PORTWYN_API_D3D11_PROFILE'], 'dxvk-kosmickrisp')
            for apis in ('d3d11', 'd3d11\nd3d12'):
                with self.subTest(apis=apis):
                    result = subprocess.run(
                        ['sh', '-c', '. "$1" || exit $?; /usr/bin/env', 'title-test',
                         str(ROOT / 'guest/runtime/graphics-profile-env')],
                        env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='composed',
                                 PORTWYN_PROCESS_APIS=apis, **chosen),
                        capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('PORTWYN_D3D11_ROUTE=C:\\windows\\portwyn\\dxmt', result.stdout)
                    self.assertIn('PORTWYN_D3D12_ROUTE=C:\\windows\\portwyn\\dxvk', result.stdout)
                    self.assertNotIn(';d3d12,d3d12core=', result.stdout)
                    self.assertEqual('PORTWYN_GRAPHICS_ROUTE_CONSTRAINT:' in result.stderr, 'd3d12' in apis)

    def test_partial_or_contradictory_generations_fail_without_exports(self):
        import copy

        profiles = dict.fromkeys(MODULE['KEYS'], '')
        profiles['PORTWYN_API_D3D11_PROFILE'] = 'dxvk-moltenvk'
        valid = snapshot_v3(profiles)
        variants = []
        for key, value in (('generation', 0), ('generation', True), ('generation', 2**64),
                           ('lane', 'other'), ('schema_version', 4), ('route_states', {}),
                           ('compatibility_options', {})):
            variants.append(dict(valid, **{key: value}))
        contradictory = copy.deepcopy(valid)
        contradictory['route_states']['PORTWYN_API_D3D9_PROFILE']['state'] = 'selected'
        variants.append(contradictory)
        no_reason = copy.deepcopy(valid)
        del no_reason['route_states']['PORTWYN_API_D3D9_PROFILE']['reason']
        variants.append(no_reason)
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            for snapshot in variants:
                with self.subTest(snapshot=snapshot):
                    path.write_text(json.dumps(snapshot))
                    result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'],
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('PORTWYN_GAME_PROFILE_REJECTED:', result.stderr)

    def test_override_live_revert_and_unknown_shortcut_keep_complete_global_policy(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            global_profiles = dict.fromkeys(MODULE['KEYS'], '')
            global_profiles['PORTWYN_API_D3D11_PROFILE'] = 'dxvk-moltenvk'
            title_profiles = dict(global_profiles, PORTWYN_API_D3D11_PROFILE='dxmt')
            snapshot = dict(schema_version=1, profiles=global_profiles, titles={'12210': {'profiles': title_profiles}})
            path.write_text(json.dumps(snapshot))
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(MODULE['selection'](path, '12210'), title_profiles)
                self.assertEqual(MODULE['selection'](path, '7'), global_profiles)
                self.assertEqual(MODULE['selection'](path, '0'), global_profiles)
                self.assertEqual(MODULE['selection'](path, ''), global_profiles)
                snapshot['titles'].clear()
                path.write_text(json.dumps(snapshot))
                self.assertEqual(MODULE['selection'](path, '12210'), global_profiles)

    def test_title_compatibility_options_are_typed_and_do_not_follow_another_title(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, compatibility_options={
                'reported-gpu': 'nvidia-rtx-3070',
                'd3d12-shader-model-66': True,
                'd3d12-claimed-feature-level': '12_1',
            })
            snapshot = dict(schema_version=2, profiles=profiles, titles={'7': title})
            path.write_text(json.dumps(snapshot))
            with contextlib.redirect_stderr(io.StringIO()):
                selected = MODULE['selection'](path, '7')
                self.assertEqual(selected['PORTWYN_TITLE_REPORTED_GPU'], '10de:2484')
                self.assertEqual(selected['PORTWYN_TITLE_D3D12_SHADER_MODEL'], '6_6')
                self.assertEqual(selected['PORTWYN_TITLE_D3D12_FEATURE_LEVEL'], '12_1')
                self.assertEqual(MODULE['selection'](path, '8'), profiles)
                title['compatibility_options'] = {
                    'reported-gpu': 'actual',
                    'd3d12-shader-model-66': False,
                    'd3d12-claimed-feature-level': 'actual',
                }
                path.write_text(json.dumps(snapshot))
                selected = MODULE['selection'](path, '7')
                for key in ('PORTWYN_TITLE_REPORTED_GPU', 'PORTWYN_TITLE_D3D12_SHADER_MODEL',
                            'PORTWYN_TITLE_D3D12_FEATURE_LEVEL'):
                    self.assertIn(key, selected)
                    self.assertEqual(selected[key], '')

            for invalid in [
                {'reported-gpu': '$(touch /tmp/bad)'},
                {'reported-gpu': '1002:73bf'},
                {'d3d12-shader-model-66': 1},
                {'d3d12-shader-model-66': 'false'},
                {'d3d12-claimed-feature-level': '12_2'},
                {'drawable-count': 3},
                [],
            ]:
                with self.subTest(invalid=invalid):
                    title['compatibility_options'] = invalid
                    path.write_text(json.dumps(snapshot))
                    result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'],
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('PORTWYN_GAME_PROFILE_REJECTED:', result.stderr)

    def test_rejected_malformed_and_shell_payload_records_never_produce_exports(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            values = [
                {},
                dict(schema_version=1, profiles={}, titles={}),
                dict(schema_version=1, profiles=profiles, titles={'7': {'error': 'saved route is unavailable'}}),
                dict(schema_version=1, profiles=dict(profiles, PORTWYN_API_D3D11_PROFILE='$(touch /tmp/bad)'), titles={}),
            ]
            for snapshot in values:
                path.write_text(json.dumps(snapshot))
                result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'], text=True, capture_output=True)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertEqual(result.stdout, '')
                self.assertIn('PORTWYN_GAME_PROFILE_REJECTED:', result.stderr)
            self.assertIn('requested=host-title-route:actual=none:reason=', result.stderr)

    def test_host_records_are_logged_without_eval_and_missing_snapshot_keeps_legacy_policy(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'missing'
            result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'], text=True, capture_output=True)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('source=global:reason=no-host-snapshot', result.stderr)


if __name__ == '__main__':
    unittest.main()
