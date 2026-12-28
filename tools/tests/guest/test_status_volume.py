
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]


def load_runtime(name):
    loader = importlib.machinery.SourceFileLoader(name.replace('-', '_'), str(ROOT / 'guest/runtime' / name))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    with patch.object(sys, 'path', [str(ROOT / 'guest/runtime'), *sys.path]):
        loader.exec_module(module)
    return module


status = load_runtime('portwyn-status')
volume = load_runtime('portwyn-volume')


class VolumeTests(unittest.TestCase):
    def test_server_volume_reaches_panel(self):
        with (patch.object(status, 'run', return_value=subprocess.CompletedProcess([], 0, '75\n', '')) as run,
              contextlib.redirect_stdout(io.StringIO()) as output):
            status.volume()
        self.assertIn('75%', output.getvalue())
        run.assert_called_once_with('/usr/local/bin/portwyn-volume', 'get')

    def test_missing_server_stays_visible_without_opening_hardware(self):
        with (patch.object(status, 'run', return_value=subprocess.CompletedProcess([], 1, '', 'unavailable')) as run,
              contextlib.redirect_stdout(io.StringIO()) as output):
            status.volume()
        self.assertIn('Audio off', output.getvalue())
        self.assertEqual(run.call_count, 1)

    def test_muted_and_malformed_sink_volume(self):
        self.assertEqual(volume.level('Volume: 0.75'), 75)
        self.assertEqual(volume.level('Volume: 0.75 [MUTED]'), 0)
        self.assertEqual(volume.level('Volume: 1.50'), 100)
        self.assertEqual(volume.mixer_state('Volume: 0.75 [MUTED]'), (75, True))
        with self.assertRaises(ValueError):
            volume.level('No default sink')

    def test_setting_slider_unmutes_sink_and_caps_gain(self):
        with (patch.object(sys, 'argv', ['portwyn-volume', 'set', '50']),
              patch.object(volume, 'command', return_value=subprocess.CompletedProcess([], 0, '', '')) as command,
              self.assertRaises(SystemExit) as exited):
            volume.main()
        self.assertEqual(exited.exception.code, 0)
        self.assertEqual(command.call_args_list, [
            unittest.mock.call('set-volume', '--limit', '1', '@DEFAULT_AUDIO_SINK@', '50%'),
            unittest.mock.call('set-mute', '@DEFAULT_AUDIO_SINK@', '0')])

    def test_panel_watch_reports_link_changes_and_only_reads_mixer_when_needed(self):
        now = 0
        events = [
            b"Event 'change' on sink-input #3\nEvent 'change' on si",
            b"nk #2\n",
            b"Event 'change' on server #0\n",
            b'',
        ]
        actions = iter((False, True, True, True, False, True))
        delays = []

        def wait(readable, _write, _except, delay):
            nonlocal now
            if next(actions):
                return readable, [], []
            delays.append(delay)
            now += delay
            return [], [], []

        states = ('Volume: 0.75', 'Volume: 0.75', 'Volume: 0.10 [MUTED]', 'Volume: 0.60')
        with (patch.object(volume, 'command', side_effect=[
                  subprocess.CompletedProcess([], 0, state, '') for state in states]) as command,
              patch.object(volume.select, 'select', side_effect=wait),
              patch.object(volume.os, 'read', side_effect=events),
              patch.object(volume.time, 'monotonic', side_effect=lambda: now),
              patch.object(volume, 'internet_connected',
                           side_effect=[True, True, False, False, False, True]),
              contextlib.redirect_stdout(io.StringIO()) as output):
            volume.watch_panel(0)

        self.assertEqual(delays, [2, 2])
        self.assertEqual(command.call_args_list, [
            unittest.mock.call('get-volume', '@DEFAULT_AUDIO_SINK@')] * len(states))
        updates = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertEqual([update['class'] for update in updates], [
            ['online', 'high'], ['offline', 'high'], ['offline', 'muted'],
            ['offline', 'medium'], ['online', 'medium'],
        ])
        self.assertTrue(all(not update['text'].strip() for update in updates))

    def test_controls_remain_visible_when_the_mixer_is_unavailable(self):
        with (patch.object(volume, 'command', side_effect=subprocess.TimeoutExpired('wpctl', 3)),
              patch.object(status, 'run', return_value=subprocess.CompletedProcess([], 1, '', '')),
              contextlib.redirect_stdout(io.StringIO()) as output):
            self.assertEqual(volume.panel_label(), 'No Sound')
            status.controls()
        self.assertTrue(output.getvalue().splitlines()[0].endswith('/preferences-system.svg'))
        self.assertEqual(output.getvalue().splitlines()[1], 'No Sound')


if __name__ == '__main__':
    unittest.main()
