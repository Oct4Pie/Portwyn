"""Check the DRM-to-labwc resize handoff without booting a VM."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
import subprocess
import json
import runpy
import selectors
import socket
import threading
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
LOADER = SourceFileLoader(
    "portwyn_wayland_display_follow",
    str(ROOT / "guest/runtime/portwyn-wayland-display-follow"),
)
FOLLOW = module_from_spec(spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(FOLLOW)
REAL_DISPLAY_MODE_OWNED = FOLLOW.display_mode_owned


class PreferredTimingTests(unittest.TestCase):
    """EDIDs the VMM writes; gpu_edid.rs checks that it still writes these files."""
    def test_reads_the_mode_and_rate_the_vmm_prefers(self):
        for name, size, rate in (('1280x720-60', '1280x720', 60), ('1512x982-30', '1512x982', 30),
                                 ('3024x1700-120', '3024x1700', 120)):
            with self.subTest(name):
                edid = (ROOT / f'tools/fixtures/display/edid-{name}.bin').read_bytes()
                mode, _, hz = (FOLLOW.preferred_timing(edid) or '@0').partition('@')
                self.assertEqual(mode, size)
                self.assertAlmostEqual(float(hz), rate, delta=.02)
                for damaged in (edid[:-1], edid[:-128], edid[:200] + bytes([edid[200] ^ 1]) + edid[201:]):
                    self.assertIsNone(FOLLOW.preferred_timing(damaged))


class WaylandDisplayFollowTests(unittest.TestCase):
    def test_steam_preset_is_held_through_play_and_restored_even_if_the_launcher_dies(self):
        launcher = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-game-diagnostics'))
        with tempfile.TemporaryDirectory() as root, selectors.DefaultSelector() as selector, \
             patch.dict(FOLLOW.os.environ, XDG_RUNTIME_DIR=root), \
             patch.object(FOLLOW, 'query_current_timings', side_effect=lambda: modes.copy()), \
             patch.object(FOLLOW, 'set_game_mode', side_effect=lambda name, mode: modes.update({name: mode})), \
             patch('builtins.print'):
            endpoint = Path(root) / 'preset.sock'
            games = FOLLOW.GameDisplays(selector, endpoint)
            games.listen()
            self.addCleanup(endpoint.unlink, missing_ok=True)
            full = '2560x1440@120.000'
            modes = {'Virtual-1': full}

            def handle():
                ready = selector.select(2)
                self.assertEqual(len(ready), 1)
                ready[0][0].data()

            def request(code):
                peer = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                peer.settimeout(2)
                peer.connect(str(endpoint))
                peer.sendall(code)
                handle()
                return peer

            try:
                with request(b'?') as peer:
                    self.assertEqual(peer.recv(1), b'0')
                self.assertEqual(modes['Virtual-1'], full)
                with request(b'P') as playing:
                    self.assertEqual(playing.recv(1), b'1')
                    self.assertEqual(modes['Virtual-1'], '1280x720@120.000')
                    with request(b'B') as other:
                        self.assertEqual(other.recv(1), b'0')
                    self.assertEqual(modes['Virtual-1'], '1280x720@120.000')
                # No orderly end message. Closing the launcher releases the mode.
                handle()
                self.assertEqual(modes['Virtual-1'], full)
                for choice in ('quality', 'balanced', 'performance'):
                    observations = []

                    def launch():
                        with launcher['display_preset'](choice, endpoint):
                            observations.append(modes['Virtual-1'])
                        observations.append(modes['Virtual-1'])

                    thread = threading.Thread(target=launch)
                    thread.start()
                    handle()
                    handle()
                    thread.join(2)
                    self.assertEqual(observations, [FOLLOW.render_mode(full, choice), full])
            finally:
                games.close()

    def test_slow_display_service_is_disconnected_before_the_game_runs(self):
        launcher = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-game-diagnostics'))
        with patch('socket.socket') as connection, patch('builtins.print'):
            peer = connection.return_value.__enter__.return_value
            peer.recv.side_effect = TimeoutError
            with launcher['display_preset']('balanced'):
                connection.return_value.__exit__.assert_called_once()
            peer.sendall.assert_called_once_with(b'B')

    def test_missing_display_service_never_retries_or_swallows_a_game_failure(self):
        launcher = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-game-diagnostics'))
        with tempfile.TemporaryDirectory() as root, patch('builtins.print'):
            with self.assertRaisesRegex(RuntimeError, 'from game'):
                with launcher['display_preset']('quality', Path(root) / 'missing'):
                    raise RuntimeError('from game')

    def test_render_mode_retains_refresh_and_alignment(self):
        for choice, size in [('quality', '1968x1108'), ('balanced', '1712x964'),
                             ('performance', '1280x720')]:
            self.assertEqual(FOLLOW.render_mode('2560x1440@119.999', choice), size + '@119.999')
        for desktop, choice in [('2560x1440', 'quality'), ('800x600@60', 'performance'),
                                ('2560x1440@60', 'off'), ('0x0@60', 'balanced')]:
            self.assertIsNone(FOLLOW.render_mode(desktop, choice))

    def test_game_restores_only_its_own_mode_even_on_an_error(self):
        full, reduced = '2560x1440@120', '1280x720@120'
        for after in (reduced, '1920x1080@60'):
            with tempfile.TemporaryDirectory() as root, \
                 patch.dict(FOLLOW.os.environ, XDG_RUNTIME_DIR=root), \
                 patch.object(FOLLOW, 'query_current_timings',
                              side_effect=[{'Virtual-1': v} for v in (full, reduced, after)]), \
                 patch.object(FOLLOW, 'set_game_mode') as change, patch('builtins.print'):
                with self.assertRaisesRegex(OSError, 'game failed'):
                    with FOLLOW.game_display('performance'):
                        change.assert_called_once_with('Virtual-1', reduced)
                        with FOLLOW.game_display('performance'):
                            change.assert_called_once_with('Virtual-1', reduced)
                        raise OSError('game failed')
                self.assertEqual(change.call_count, 2 if after == reduced else 1)
                if after == reduced:
                    change.assert_called_with('Virtual-1', full)

    def test_game_does_not_take_over_a_fullscreen_or_unknown_display(self):
        for owned in (True, None):
            self.ownership.return_value = owned
            with tempfile.TemporaryDirectory() as root, \
                 patch.dict(FOLLOW.os.environ, XDG_RUNTIME_DIR=root), \
                 patch.object(FOLLOW, 'query_current_timings', return_value={'Virtual-1': '2560x1440@120'}), \
                 patch.object(FOLLOW, 'set_game_mode') as change, patch('builtins.print'):
                with FOLLOW.game_display('quality'):
                    pass
                change.assert_not_called()

    def test_later_fullscreen_owner_defers_restoration_until_idle(self):
        full, target = '1280x720@120', '984x554@120'
        with tempfile.TemporaryDirectory() as root, \
             patch.dict(FOLLOW.os.environ, XDG_RUNTIME_DIR=root), \
             patch.object(FOLLOW, 'query_current_timings',
                          side_effect=[{'Virtual-1': v} for v in (full, target, target, target)]), \
             patch.object(FOLLOW, 'set_game_mode') as change, \
             patch.object(FOLLOW, 'defer_restore') as defer, \
             patch.object(FOLLOW, 'reconcile', return_value=True) as reconcile, patch('builtins.print'):
            directory = FOLLOW.Path(root)
            with FOLLOW.game_display('quality'):
                self.ownership.return_value = True
            change.assert_called_once_with('Virtual-1', target)
            defer.assert_called_once_with(directory, target)
            self.assertIsNone(FOLLOW.restore_if_idle(directory, target))
            reconcile.assert_not_called()
            self.ownership.return_value = False
            self.assertTrue(FOLLOW.restore_if_idle(directory, target))
            reconcile.assert_called_once_with()

    def test_deferred_restore_respects_later_resize_and_game_lock(self):
        with tempfile.TemporaryDirectory() as root, \
             patch.object(FOLLOW, 'query_current_timings', return_value={'Virtual-1': '1280x720@60'}), \
             patch.object(FOLLOW, 'reconcile') as reconcile:
            directory = FOLLOW.Path(root)
            with (directory / 'portwyn-game-display.lock').open('a') as lock:
                FOLLOW.fcntl.flock(lock, FOLLOW.fcntl.LOCK_EX)
                self.assertIsNone(FOLLOW.restore_if_idle(directory, '1280x720@60'))
            self.assertFalse(FOLLOW.restore_if_idle(directory, '1280x720@120'))
            self.assertFalse(FOLLOW.restore_if_idle(directory, 'bad-mode'))
            reconcile.assert_not_called()

    def setUp(self):
        ownership = patch.object(FOLLOW, 'display_mode_owned', return_value=False)
        self.ownership = ownership.start()
        self.addCleanup(ownership.stop)

    def test_fullscreen_or_unknown_ownership_never_queries_or_changes_modes(self):
        for owned in (True, None):
            self.ownership.return_value = owned
            with patch.object(FOLLOW, 'requested_modes') as modes, \
                 patch.object(FOLLOW.subprocess, 'run') as run:
                self.assertIsNone(FOLLOW.reconcile())
            modes.assert_not_called()
            run.assert_not_called()

    def test_fullscreen_starting_during_retry_prevents_another_modeset(self):
        self.ownership.side_effect = [False, True]
        with patch.object(FOLLOW, 'requested_modes', return_value={'Virtual-1': '1280x720'}), \
             patch.object(FOLLOW, 'query_current_modes', return_value={'Virtual-1': '800x500'}), \
             patch.object(FOLLOW.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, '', '')) as run, \
             patch.object(FOLLOW.time, 'sleep'), patch('builtins.print'):
            self.assertIsNone(FOLLOW.reconcile())
        self.assertEqual(run.call_count, 1)

    def test_a_long_fullscreen_game_is_asked_about_less_and_less(self):
        clock, asked = [0.0], []

        class Selector:
            def __init__(self): self.event = None
            def register(self, file, *_): self.event = self.event or file
            def close(self): pass
            def select(self, timeout):
                clock[0] += timeout
                return []

        def reconcile():
            asked.append(clock[0])
            if len(asked) == 8:
                raise KeyboardInterrupt
            return None

        with tempfile.TemporaryDirectory(dir='/tmp') as directory, \
                patch.dict(FOLLOW.os.environ, XDG_RUNTIME_DIR=directory), \
                patch.object(FOLLOW.subprocess, 'Popen'), patch.object(FOLLOW.signal, 'signal'), \
                patch.object(FOLLOW.selectors, 'DefaultSelector', Selector), \
                patch.object(FOLLOW.GameDisplays, 'listen'), \
                patch.object(FOLLOW.time, 'monotonic', side_effect=lambda: clock[0]), \
                patch.object(FOLLOW, 'reconcile', reconcile), self.assertRaises(KeyboardInterrupt):
            FOLLOW.watch()
        self.assertEqual([round(b - a, 2) for a, b in zip(asked, asked[1:])], [0.5, 1, 2, 2, 2, 2, 2])

    def test_missing_bridge_is_unknown(self):
        with patch.dict(FOLLOW.os.environ, {'XDG_RUNTIME_DIR': '/nonexistent/portwyn-test'}):
            # Call the real function while the default observation is mocked.
            self.assertIsNone(REAL_DISPLAY_MODE_OWNED())

    def test_only_successful_boolean_socket_reports_authorize_modesets(self):
        for report, expected in [
                ({'display_mode_owned': False}, False),
                ({'display_mode_owned': True}, True),
                ({'display_mode_owned': False, 'error': True}, None),
                ({}, None), ({'display_mode_owned': 0}, None), ([], None)]:
            with self.subTest(report=report), \
                 patch.dict(FOLLOW.os.environ, {'XDG_RUNTIME_DIR': '/run/user/1000'}), \
                 patch.object(FOLLOW.socket, 'socket') as socket:
                client = socket.return_value.__enter__.return_value
                client.makefile.return_value.readline.return_value = json.dumps(report).encode() + b'\n'
                self.assertIs(REAL_DISPLAY_MODE_OWNED(), expected)
                self.assertIs(json.loads(client.sendall.call_args.args[0])['include_apps'], False)

    def test_matching_size_at_wrong_or_missing_rate_does_not_pass(self):
        self.assertFalse(FOLLOW.same_mode('1280x720@60', '1280x720@120'))
        self.assertFalse(FOLLOW.same_mode('1280x720', '1280x720@30'))
        self.assertTrue(FOLLOW.same_mode('1280x720@119.998', '1280x720@120'))

    def test_rate_selection_requires_observed_adoption(self):
        with patch.object(FOLLOW, 'requested_modes', return_value={'Virtual-1': '1280x720@30.000'}), \
             patch.object(FOLLOW, 'query_current_timings', return_value={'Virtual-1': '1280x720@60.000'}), \
             patch.object(FOLLOW.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, '', '')) as run, \
             patch.object(FOLLOW.time, 'sleep'), patch('builtins.print'):
            self.assertFalse(FOLLOW.reconcile())
        self.assertEqual(run.call_count, 3)
        self.assertEqual(run.call_args.args[0], ['wlr-randr', '--output', 'Virtual-1', '--custom-mode', '1280x720@30.000'])

    def test_kernel_preferred_mode_wins_over_stale_compositor_list(self):
        with tempfile.TemporaryDirectory() as directory:
            connector = Path(directory) / "card0-Virtual-1"
            connector.mkdir()
            (connector / "status").write_text("connected\n")
            (connector / "modes").write_text("3024x1700\n4096x2160\n")
            self.assertEqual(
                FOLLOW.requested_modes(Path(directory)),
                {"Virtual-1": "3024x1700"},
            )

    def test_current_mode_parsing_ignores_preferred_without_current(self):
        output = '''Virtual-1 "(null) (null) (Virtual-1)"
  Modes:
    2560x1440 px, 59.973999 Hz (preferred)
    1920x1080 px, 60.000000 Hz (current)
'''
        self.assertEqual(FOLLOW.current_modes(output), {"Virtual-1": "1920x1080"})

    def test_current_custom_mode_has_no_refresh_comma(self):
        output = '''Virtual-1 "(null) (null) (Virtual-1)"
  Modes:
    2560x1440 px, 59.973999 Hz (preferred)
    3024x1700 px (current)
'''
        self.assertEqual(FOLLOW.current_modes(output), {"Virtual-1": "3024x1700"})

    def test_reconcile_requests_custom_mode_and_verifies_adoption(self):
        with patch.object(FOLLOW, "requested_modes", return_value={"Virtual-1": "3024x1700"}), \
             patch.object(FOLLOW, "query_current_modes", side_effect=[
                 {"Virtual-1": "2560x1440"}, {"Virtual-1": "3024x1700"},
             ]), \
             patch.object(FOLLOW.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, "", "")) as run, \
             patch("builtins.print"):
            self.assertTrue(FOLLOW.reconcile())
        run.assert_called_once_with(
            ["wlr-randr", "--output", "Virtual-1", "--custom-mode", "3024x1700"],
            capture_output=True, text=True, timeout=3, check=False,
        )

    def test_already_current_mode_does_not_submit_another_modeset(self):
        with patch.object(FOLLOW, "requested_modes", return_value={"Virtual-1": "3024x1700"}), \
             patch.object(FOLLOW, "query_current_modes", return_value={"Virtual-1": "3024x1700"}), \
             patch.object(FOLLOW.subprocess, "run") as run:
            self.assertTrue(FOLLOW.reconcile())
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
