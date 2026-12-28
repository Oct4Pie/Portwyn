
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import json
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


class BrowserLauncherTests(unittest.TestCase):
    def test_desktop_transport_and_local_crash_settings_reach_the_browser(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            probe = root / 'probe'
            probe.write_text('#!/bin/sh\nprintf "%s\\n" "$CHROME_HEADLESS" "$BREAKPAD_DUMP_LOCATION" "$@"\n')
            probe.chmod(0o755)
            launcher = root / 'browser'
            launcher.write_text((ROOT/'guest/runtime/portwyn-browser').read_text().replace('/opt/portwyn/chromium/chromium', str(probe)))
            for desktop, transport in [('wayland', 'wayland'), ('x11', 'x11')]:
                result = subprocess.check_output(['sh', str(launcher), 'https://example.com'],
                    env=dict(os.environ, HOME=str(root), XDG_CACHE_HOME=str(root/'cache'), XDG_SESSION_TYPE=desktop), text=True)
                lines = result.splitlines()
                self.assertEqual(lines[:2], ['1', str(root/'cache/portwyn/browser-crashes')])
                self.assertIn('--ozone-platform='+transport, lines)
                self.assertIn('--disable-background-networking', lines)
                self.assertEqual(lines[-1], 'https://example.com')
                self.assertTrue(Path(lines[1]).is_dir())

    def test_links_opened_from_steam_do_not_inherit_steam_libraries(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            probe = root / 'probe'
            probe.write_text('#!/bin/sh\nprintf "%s\\n" "${LD_LIBRARY_PATH-unset}" "${LD_PRELOAD-unset}"\n')
            probe.chmod(0o755)
            launcher = root / 'browser'
            launcher.write_text((ROOT/'guest/runtime/portwyn-browser').read_text().replace('/opt/portwyn/chromium/chromium', str(probe)))
            steam = '/home/portwyn/.local/share/Steam'
            cases = [
                (steam + '/steamrtarm64:/opt/portwyn/zink/lib/aarch64-linux-gnu',
                 steam + '/ubuntu12_64/gameoverlayrenderer.so', '/opt/portwyn/zink/lib/aarch64-linux-gnu', 'unset'),
                (steam + '/steamrtarm64', '', 'unset', ''),
                # Steam also names its folders through the ~/.steam links.
                ('/home/portwyn/.steam/ubuntu12_32:/usr/lib/keep', '/usr/lib/keep.so gameoverlayrenderer.so',
                 '/usr/lib/keep', '/usr/lib/keep.so'),
            ]
            for library_path, preload, expected_path, expected_preload in cases:
                env = dict(os.environ, HOME=str(root), XDG_CACHE_HOME=str(root/'cache'),
                           LD_LIBRARY_PATH=library_path, LD_PRELOAD=preload)
                lines = subprocess.check_output(['sh', str(launcher)], env=env, text=True).splitlines()
                self.assertEqual(lines, [expected_path, expected_preload])

    def browser_graphics_environment(self, desktop, settings, *arguments):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            probe = root / 'probe'
            names = ('PORTWYN_GRAPHICS_PROFILE', 'VN_PORTWYN_HOST_LANE', 'VK_DRIVER_FILES',
                     'VK_ICD_FILENAMES', 'GALLIUM_DRIVER', 'MESA_LOADER_DRIVER_OVERRIDE',
                     'LIBGL_ALWAYS_SOFTWARE', 'LIBGL_DRIVERS_PATH', 'LD_LIBRARY_PATH')
            probe.write_text('#!/bin/sh\n' + ''.join('printf \"%s\\n\" \"${'+name+'-unset}\"\n' for name in names) +
                             'printf \"%s\\n\" \"$@\"\n')
            probe.chmod(0o755)
            boot = root / 'cmdline'
            boot.write_text('portwyn.desktop_profile=' + desktop + '\n')
            launcher = root / 'browser'
            launcher.write_text((ROOT/'guest/runtime/portwyn-browser').read_text()
                                .replace('/opt/portwyn/chromium/chromium', str(probe))
                                .replace('/proc/cmdline', str(boot)))
            result = subprocess.check_output(['sh', str(launcher), *arguments],
                    env=dict(os.environ, HOME=str(root), XDG_CACHE_HOME=str(root/'cache'),
                             XDG_SESSION_TYPE='wayland', **settings), text=True)
            lines = result.splitlines()
            return dict(zip(names, lines)), lines[len(names):]

    def test_native_browser_from_game_recovers_exact_desktop_route(self):
        zink = '/opt/portwyn/zink/lib/aarch64-linux-gnu'
        for lane in ('kosmickrisp', 'moltenvk'):
            with self.subTest(lane=lane):
                desktop = 'opengl-zink-' + lane
                game_lane = 'moltenvk' if lane == 'kosmickrisp' else 'kosmickrisp'
                values, args = self.browser_graphics_environment(desktop, {
                    'PORTWYN_DESKTOP_PROFILE': 'opengl-zink-' + game_lane,
                    'PORTWYN_GRAPHICS_PROFILE': 'dxvk-' + game_lane,
                    'PORTWYN_ROUTE_TITLE_ID': 'fixture-title',
                    'VN_PORTWYN_HOST_LANE': game_lane,
                    'GALLIUM_DRIVER': 'llvmpipe', 'MESA_LOADER_DRIVER_OVERRIDE': 'llvmpipe',
                    'LIBGL_ALWAYS_SOFTWARE': 'true', 'LIBGL_DRIVERS_PATH': '/game/dri',
                    'VK_DRIVER_FILES': '/game/lvp_icd.json', 'VK_ICD_FILENAMES': '/game/icd.json',
                    'LD_LIBRARY_PATH': zink+':/custom/lib:'+zink+':/game/Steam/steamrt'},
                    '--disable-gpu', 'about:blank')
                self.assertEqual(values, {'PORTWYN_GRAPHICS_PROFILE': desktop,
                    'VN_PORTWYN_HOST_LANE': lane,
                    'VK_DRIVER_FILES': '/usr/share/vulkan/icd.d/virtio_icd.json',
                    'VK_ICD_FILENAMES': 'unset', 'GALLIUM_DRIVER': 'zink',
                    'MESA_LOADER_DRIVER_OVERRIDE': 'zink', 'LIBGL_ALWAYS_SOFTWARE': 'unset',
                    'LIBGL_DRIVERS_PATH': zink+'/dri', 'LD_LIBRARY_PATH': zink+':/custom/lib'})
                self.assertIn('--disable-gpu', args)
                self.assertNotIn('--no-sandbox', args)

    def test_native_browser_preserves_non_zink_desktop_and_direct_override(self):
        zink = '/opt/portwyn/zink/lib/aarch64-linux-gnu'
        for desktop, driver, override, software in (
                ('opengl-virgl', 'virgl', 'virtio_gpu', 'unset'),
                ('opengl-software', 'llvmpipe', 'llvmpipe', 'true')):
            with self.subTest(desktop=desktop):
                values, _ = self.browser_graphics_environment(desktop, {
                    'PORTWYN_GRAPHICS_PROFILE': 'dxvk-moltenvk',
                    'VN_PORTWYN_HOST_LANE': 'moltenvk', 'GALLIUM_DRIVER': 'zink',
                    'LD_LIBRARY_PATH': zink+':/custom/lib', 'LIBGL_DRIVERS_PATH': zink+'/dri'}, 'about:blank')
                self.assertEqual(values['PORTWYN_GRAPHICS_PROFILE'], desktop)
                self.assertEqual(values['VN_PORTWYN_HOST_LANE'], 'unset')
                self.assertEqual(values['GALLIUM_DRIVER'], driver)
                self.assertEqual(values['MESA_LOADER_DRIVER_OVERRIDE'], override)
                self.assertEqual(values['LIBGL_ALWAYS_SOFTWARE'], software)
                self.assertEqual(values['LIBGL_DRIVERS_PATH'], 'unset')
                self.assertEqual(values['LD_LIBRARY_PATH'], '/custom/lib')
        values, args = self.browser_graphics_environment('opengl-zink-kosmickrisp', {
                    'PORTWYN_GRAPHICS_PROFILE': 'opengl-zink-moltenvk',
                    'VN_PORTWYN_HOST_LANE': 'moltenvk', 'GALLIUM_DRIVER': 'zink'},
                    '--use-angle=gl', 'about:blank')
        self.assertEqual(values['VN_PORTWYN_HOST_LANE'], 'moltenvk')
        self.assertIn('--use-angle=gl', args)

    def test_composed_title_and_standalone_opengl_title_are_desktop_browser_children(self):
        for profile, additional in (('composed', {}), ('opengl-zink-moltenvk', {'PORTWYN_ROUTE_TITLE_ID': 'fixture-game'}),
                                    ('opengl-zink-moltenvk', {'STEAM_COMPAT_APP_ID': '9999'})):
            with self.subTest(profile=profile, additional=additional):
                zink = '/opt/portwyn/zink/lib/aarch64-linux-gnu'
                values, _ = self.browser_graphics_environment('opengl-zink-kosmickrisp', {
                    'PORTWYN_GRAPHICS_PROFILE': profile, 'VN_PORTWYN_HOST_LANE': 'moltenvk',
                    'GALLIUM_DRIVER': 'zink', 'MESA_LOADER_DRIVER_OVERRIDE': 'zink',
                    'LD_LIBRARY_PATH': zink, 'LIBGL_DRIVERS_PATH': zink+'/dri',
                    'VK_DRIVER_FILES': '/usr/share/vulkan/icd.d/virtio_icd.json', **additional}, 'about:blank')
                self.assertEqual(values['VN_PORTWYN_HOST_LANE'], 'kosmickrisp')
                self.assertEqual(values['LD_LIBRARY_PATH'], zink)
                self.assertEqual(values['PORTWYN_GRAPHICS_PROFILE'], 'opengl-zink-kosmickrisp')

    def test_without_known_desktop_profile_does_not_invent_a_route(self):
        values, _ = self.browser_graphics_environment('unknown', {
                    'PORTWYN_GRAPHICS_PROFILE': 'composed', 'VN_PORTWYN_HOST_LANE': 'moltenvk'}, 'about:blank')
        self.assertEqual(values['PORTWYN_GRAPHICS_PROFILE'], 'composed')
        self.assertEqual(values['VN_PORTWYN_HOST_LANE'], 'moltenvk')

    def test_metrics_policy_and_url_handlers_use_the_product_launcher(self):
        policy = json.loads((ROOT/'guest/runtime/chromium-policy.json').read_text())
        self.assertFalse(policy['MetricsReportingEnabled'])
        self.assertFalse(policy['UrlKeyedAnonymizedDataCollectionEnabled'])
        self.assertIn('x-scheme-handler/https=portwyn-browser.desktop', (ROOT/'guest/runtime/mimeapps.list').read_text())
