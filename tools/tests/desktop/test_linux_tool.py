"""Portwyn's in-container tool for Linux versions applies per-app choices."""
from pathlib import Path
import os
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / 'guest/runtime/portwyn-linux-run'
SETTINGS = '/mnt/mac/Shared/PortwynSettings/linux-title-compilation.txt'


class LinuxToolTests(unittest.TestCase):
    def run_tool(self, settings, appid, inherited=None, arch='aarch64'):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'settings.txt'
            script = Path(directory) / 'portwyn-linux-run'
            if settings is not None:
                path.write_text(settings)
            text = SCRIPT.read_text()
            self.assertIn(SETTINGS, text)
            helper_root = Path(directory) / 'limiter'
            helper_root.mkdir()
            for file in ('VkLayer_PORTWYN_frame_limiter.json', 'libVkLayer_PORTWYN_frame_limiter.so'):
                (helper_root / file).touch()
            helper = (ROOT / 'tools/desktop/vk-frame-limiter/frame-rate-env').read_text()
            (helper_root / 'frame-rate-env').write_text(helper.replace('/opt/portwyn/frame-limiter', str(helper_root)))
            self.assertIn('uname -m 2>/dev/null', text)
            text = text.replace('uname -m 2>/dev/null', 'printf ' + arch)
            script.write_text(text.replace(SETTINGS, str(path)).replace('/opt/portwyn/frame-limiter', str(helper_root)))
            env = {'PATH': '/usr/bin:/bin', 'SteamAppId': appid, **(inherited or {})}
            result = subprocess.run(['/bin/sh', str(script), 'waitforexitandrun', '/usr/bin/env'],
                                    env=env, capture_output=True, text=True, check=True)
            return dict(line.split('=', 1) for line in result.stdout.splitlines()), result.stderr

    def test_app_lines_replace_defaults_and_the_desktop_choice(self):
        env, log = self.run_tool(
            'default PORTWYN_COLD_DRAW_MODE=skip-until-ready\n'
            'default PORTWYN_COLD_DRAW_WAIT_MS=10\n'
            '440 PORTWYN_COLD_DRAW_MODE=off\n'
            '570 PORTWYN_COLD_DRAW_MODE=bounded\n', '440', {'PORTWYN_COLD_DRAW_MODE': 'off-from-desktop'})
        self.assertEqual(env['PORTWYN_COLD_DRAW_MODE'], 'off')
        self.assertEqual(env['PORTWYN_COLD_DRAW_WAIT_MS'], '10')
        self.assertIn('app_id=440:cold_draws=off', log)
        env, _ = self.run_tool('default PORTWYN_COLD_DRAW_MODE=skip-until-ready\n', '730',
                               {'PORTWYN_COLD_DRAW_MODE': 'off'})
        self.assertEqual(env['PORTWYN_COLD_DRAW_MODE'], 'skip-until-ready')

    def test_game_does_not_keep_steams_out_of_memory_protection(self):
        with tempfile.TemporaryDirectory() as directory:
            score = Path(directory) / 'score'
            script = Path(directory) / 'tool'
            script.write_text(SCRIPT.read_text().replace('/proc/self/oom_score_adj', str(score)))
            for path in (score, Path(directory) / 'missing/score'):
                script.write_text(SCRIPT.read_text().replace('/proc/self/oom_score_adj', str(path)))
                result = subprocess.run(['/bin/dash', str(script), 'run', '/bin/echo', 'started'],
                                        capture_output=True, text=True)
                self.assertEqual(result.stdout, 'started\n', result.stderr)
            self.assertEqual(score.read_text(), '0\n')

    def test_unknown_keys_and_unsafe_values_are_ignored(self):
        env, _ = self.run_tool(
            'default LD_PRELOAD=evil\n'
            'default PORTWYN_COLD_DRAW_MODE=$(touch_x)\n'
            'default PORTWYN_COLD_DRAW_WAIT_MS=10\n', '440')
        self.assertNotIn('LD_PRELOAD', env)
        self.assertNotIn('PORTWYN_COLD_DRAW_MODE', env)
        self.assertEqual(env['PORTWYN_COLD_DRAW_WAIT_MS'], '10')

    def test_missing_settings_still_start_the_game(self):
        env, log = self.run_tool(None, '440', {'PORTWYN_COLD_DRAW_MODE': 'off'})
        self.assertEqual(env['PORTWYN_COLD_DRAW_MODE'], 'off')
        self.assertIn('source=none', log)

    def test_native_frame_rate_and_optional_x86_provider_are_distinct(self):
        settings = 'default PORTWYN_FRAME_RATE_LIMIT=60\n'
        env, log = self.run_tool(settings, '440', {'PORTWYN_VK_FRAME_RATE': '30'})
        self.assertEqual(env['PORTWYN_VK_FRAME_RATE'], '30')
        self.assertEqual(env['PORTWYN_FRAME_LIMITER_ENABLE'], '1')
        self.assertNotIn('PORTWYN_FRAME_RATE_LIMIT', env)
        self.assertIn('value=60:vulkan=30', log)
        env, _ = self.run_tool('default PORTWYN_FRAME_RATE_LIMIT=0\n', '440')
        self.assertNotIn('VK_ADD_IMPLICIT_LAYER_PATH', env)
        for arch in ('x86_64', 'i686'):
            env, log = self.run_tool(settings, '440', arch=arch)
            self.assertNotIn('VK_ADD_IMPLICIT_LAYER_PATH', env)
            self.assertNotIn('PORTWYN_FRAME_LIMITER_ENABLE', env)
            self.assertIn('vulkan=unsupported-guest-abi', log)

    def test_each_tool_requires_the_container_steam_chose(self):
        required = {'scout': '1070560', 'soldier': '1391110', 'sniper': '1628350'}
        for runtime, appid in required.items():
            folder = ROOT / 'guest/runtime/steam-linux' / ('portwyn-linux-' + runtime)
            manifest = (folder / 'toolmanifest.vdf').read_text()
            self.assertIn('"require_tool_appid" "' + appid + '"', manifest)
            self.assertIn('"/portwyn-linux-run %verb%"', manifest)
            self.assertIn('"portwyn-linux-' + runtime + '"', (folder / 'compatibilitytool.vdf').read_text())
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertIn('for runtime in scout soldier sniper; do', builder)


if __name__ == '__main__':
    unittest.main()
