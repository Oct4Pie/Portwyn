"""Offline evdev contract; no controller, game input or VM is opened."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import copy
import json
import socket
import tempfile
import threading
import time
import importlib.machinery
import importlib.util
from pathlib import Path
import unittest
import struct
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader('portwyn_gamepads', str(ROOT / 'guest/runtime/portwyn-gamepads'))
spec = importlib.util.spec_from_loader(loader.name, loader)
bridge = importlib.util.module_from_spec(spec)
loader.exec_module(bridge)
NEUTRAL = dict(buttons=0, sticks=[0] * 4, triggers=[0] * 2, hat=[0] * 2)


class FakeDevice:
    def __init__(self, slot):
        self.slot, self.closed, self.states = slot, False, []

    def close(self):
        self.closed = True

    def update(self, pad):
        self.states.append(copy.deepcopy(pad))


class GamepadTests(unittest.TestCase):
    def test_every_button_has_its_standard_linux_code_and_no_extra_press(self):
        for bit, code in enumerate(bridge.BUTTONS):
            pad = dict(NEUTRAL, buttons=1 << bit)
            events = bridge.events(pad)
            self.assertEqual([e for e in events if e[0] == 1 and e[2]], [(1, code, 1)])
            self.assertEqual(events[-1], (0, 0, 0))

    def test_face_buttons_keep_their_letters(self):
        # Mac bits 0-3 are the buttons marked A, B, X and Y on an Xbox pad
        # (bottom, right, left, top), and Linux's BTN_A, BTN_B, BTN_X, BTN_Y.
        # SDL and Wine read them by letter.
        for bit, code in enumerate((0x130, 0x131, 0x133, 0x134)):
            events = bridge.events(dict(NEUTRAL, buttons=1 << bit))
            self.assertEqual([e[1] for e in events if e[0] == 1 and e[2]], [code])

    def test_both_sticks_triggers_and_hat_have_distinct_axes(self):
        pad = dict(NEUTRAL, sticks=[-32768, 32767, 123, -456], triggers=[65535, 0], hat=[-1, 1])
        self.assertEqual([e for e in bridge.events(pad) if e[0] == 3],
                         [(3, 0, -32768), (3, 1, 32767), (3, 3, 123), (3, 4, -456),
                          (3, 2, 65535), (3, 5, 0), (3, 16, -1), (3, 17, 1)])

    def test_hotplug_multiple_slots_disconnect_and_reconnect(self):
        sink = bridge.Bridge(FakeDevice)
        sink.update([NEUTRAL] * 4)
        original = sink.devices[:]
        sink.update([NEUTRAL, None, NEUTRAL, NEUTRAL])
        self.assertTrue(original[1].closed)
        self.assertIs(sink.devices[2], original[2])
        sink.update([NEUTRAL] * 4)
        self.assertIsNot(sink.devices[1], original[1])
        sink.update([None] * 4)
        self.assertEqual(sink.devices, [None] * 4)

    def test_focus_release_clears_every_held_control_without_unplugging(self):
        sink = bridge.Bridge(FakeDevice)
        sink.update([dict(NEUTRAL, buttons=0x7ff, sticks=[32767] * 4), None, None, None])
        device = sink.devices[0]
        sink.update([NEUTRAL, None, None, None])
        self.assertIs(sink.devices[0], device)
        self.assertEqual(device.states[-1], NEUTRAL)

    def test_malformed_snapshot_cannot_partially_apply(self):
        for invalid in ([NEUTRAL] * 5, [dict(NEUTRAL, buttons=0x8000)] + [None] * 3,
                        [dict(NEUTRAL, sticks=[32768] * 4)] + [None] * 3,
                        [dict(NEUTRAL, triggers=[-1, 0])] + [None] * 3,
                        [dict(NEUTRAL, hat=[2, 0])] + [None] * 3,
                        [dict(NEUTRAL, extra=1)] + [None] * 3,
                        [dict(NEUTRAL, buttons=True)] + [None] * 3):
            sink = bridge.Bridge(FakeDevice)
            with self.assertRaises(ValueError):
                sink.update(invalid)
            self.assertEqual(sink.devices, [None] * 4)

    def test_input_timeout_removes_all_devices(self):
        sink = bridge.Bridge(FakeDevice)
        self.assertIsNone(sink.expire(sink.last))
        sink.update([NEUTRAL] * 4)
        devices = sink.devices[:]
        self.assertAlmostEqual(sink.expire(sink.last + 0.99), 0.01)
        self.assertFalse(any(d.closed for d in devices))
        self.assertEqual(sink.expire(sink.last + 1), 9)
        self.assertFalse(any(d.closed for d in devices))
        self.assertIsNone(sink.expire(sink.last + 10))
        self.assertTrue(all(d.closed for d in devices))
        sink.update([None, NEUTRAL, None, None])
        self.assertEqual(sink.expire(sink.last), 1)
        sink.update([None] * 4)
        self.assertIsNone(sink.expire(sink.last))

    def test_a_stall_releases_the_buttons_and_keeps_the_pad(self):
        now = [100.0]
        with patch.object(bridge.time, 'monotonic', lambda: now[0]):
            sink = bridge.Bridge(FakeDevice)
            held = dict(NEUTRAL, buttons=1, sticks=[30000, 0, 0, 0], triggers=[65535, 0], hat=[1, 0])
            sink.update([held, None, None, None])
            pad = sink.devices[0]
            sent = []
            pad.update = sent.append
            now[0] += 1
            self.assertEqual(sink.expire(now[0]), 9)
            self.assertEqual(sent, [NEUTRAL])
            now[0] += 8
            self.assertEqual(sink.expire(now[0]), 1)
            self.assertEqual(sent, [NEUTRAL])
            sink.update([held, None, None, None])
            self.assertIs(sink.devices[0], pad)
            self.assertEqual(sent, [NEUTRAL, held])
            now[0] += 1
            sink.expire(now[0])
            self.assertEqual(sent, [NEUTRAL, held, NEUTRAL])

            def broken(_):
                raise OSError('device lost')
            sink.update([held, None, None, None])
            pad.update = broken
            now[0] += 1
            self.assertIsNone(sink.expire(now[0]))
            self.assertTrue(pad.closed)

    def test_late_or_damaged_messages_do_not_unplug_a_pad(self):
        with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
            path = str(Path(tmp) / 's')
            made = []

            def factory(slot):
                made.append(FakeDevice(slot))
                return made[-1]

            def send(payload, delay=0):
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(2)
                    client.connect(path)
                    time.sleep(delay)
                    try:
                        client.sendall(payload)
                        client.shutdown(socket.SHUT_WR)
                        return client.recv(1024)
                    except OSError:
                        return b''

            pads = bridge.Bridge(factory)
            good = json.dumps([NEUTRAL, None, None, None]).encode()
            with patch.object(bridge, 'SOCKET', path), patch.object(bridge, 'REMOVE_AFTER', 1.5), \
                    patch.object(bridge, 'Bridge', lambda access: pads):
                threading.Thread(target=bridge.serve, daemon=True).start()
                for _ in range(200):
                    if Path(path).exists():
                        break
                    time.sleep(0.01)
                time.sleep(0.05)
                self.assertEqual(send(good), b'ok')
                self.assertEqual(send(good, delay=0.07), b'ok')
                send(good, delay=0.15)
                send(b'{')
                self.assertEqual(send(good), b'ok')
                self.assertEqual(len(made), 1)
                self.assertFalse(made[0].closed)
                time.sleep(1.2)
                self.assertFalse(made[0].closed)
                time.sleep(0.5)
                self.assertTrue(made[0].closed)

    def test_device_failure_releases_other_pads(self):
        sink = bridge.Bridge(FakeDevice)
        sink.update([NEUTRAL] * 4)
        devices = sink.devices[:]
        with patch.object(devices[2], 'update', side_effect=OSError('disconnected')):
            with self.assertRaises(OSError):
                sink.update([NEUTRAL] * 4)
        self.assertTrue(all(d.closed for d in devices))

    def test_steam_input_access_tracks_first_and_last_pad_including_timeout(self):
        changes = []
        sink = bridge.Bridge(FakeDevice, access=changes.append)
        sink.update([None] * 4)
        sink.update([NEUTRAL, None, None, None])
        sink.update([None, None, NEUTRAL, NEUTRAL])
        sink.update([None, None, None, NEUTRAL])
        self.assertEqual(changes, [True])
        sink.update([None] * 4)
        sink.update([NEUTRAL] * 4)
        sink.expire(sink.last + 10)
        sink.close()
        self.assertEqual(changes, [True, False, True, False])

    def test_bad_device_creation_restores_root_only_access(self):
        changes = []
        def fail(slot):
            self.assertEqual(changes, [True])
            raise OSError('device unavailable')
        sink = bridge.Bridge(fail, access=changes.append)
        with self.assertRaises(OSError):
            sink.update([NEUTRAL] * 4)
        self.assertEqual(changes, [True, False])

    def test_steam_input_never_gives_away_ownership_or_other_evdev_devices(self):
        with patch.object(bridge.os, 'chown') as chown:
            for connected, group in [(True, 1000), (False, 0)]:
                bridge.steam_input_access(connected)
                chown.assert_called_with('/dev/uinput', 0, group, follow_symlinks=False)
        source = (ROOT / 'guest/runtime/portwyn-runtime-init').read_text()
        rule = source.split("72-portwyn-steam-input.rules <<'RULES'\n")[1].splitlines()[0]
        for match in ('/devices/virtual/input/', 'ENV{ID_INPUT_JOYSTICK}=="1"',
                      'ATTRS{id/vendor}=="28de"', 'ATTRS{id/product}=="11ff"',
                      'GROUP="1000"', 'MODE="0660"'):
            self.assertIn(match, rule)
        self.assertLess(source.index(rule), source.index('systemd-udevd --daemon'))

    def test_kernel_and_guest_recipe_deliver_the_bridge(self):
        source = (ROOT / 'tools/containers/linux-kernel-builder/build.sh').read_text()
        self.assertIn('$config --enable INPUT_UINPUT', source)
        recipe = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertEqual(recipe.count('"$project_dir/guest/runtime/portwyn-gamepads"'), 2)
        self.assertIn('portwyn-gamepads', (ROOT / 'guest/runtime/portwyn-agent-service').read_text())

    def test_actual_uinput_setup_uses_modern_abi_and_complete_event_batches(self):
        calls = []
        def ioctl(fd, request, arg=None, mutate=False):
            calls.append((request, arg))
            if request == 0x8100552c:
                arg[:8] = b'input42\0'
        def write(fd, data):
            self.assertEqual(fd, 42)
            self.assertEqual(len(data), 20 * 24)
            self.assertEqual(struct.unpack('=qqHHi', data[-24:]), (0, 0, 0, 0, 0))
            return len(data)
        with patch.object(bridge.os, 'open', return_value=42), \
             patch.object(bridge.os, 'close') as close, \
             patch.object(bridge.fcntl, 'ioctl', side_effect=ioctl), \
             patch.object(bridge.glob, 'glob', return_value=[]), \
             patch.object(bridge.os, 'write', side_effect=write):
            device = bridge.Device(2)
            device.update(NEUTRAL)
            device.close()
            close.assert_called_once_with(42)
        setup = next(value for code, value in calls if code == 0x405c5503)
        self.assertEqual(len(setup), 92)
        self.assertEqual(struct.unpack('=4H80sI', setup)[4].rstrip(b'\0'), b'Portwyn Controller 3')
        axes = [struct.unpack('=H2x6i', value) for code, value in calls if code == 0x401c5504]
        self.assertEqual(len(axes), 8)
        self.assertEqual(next(a[2:4] for a in axes if a[0] == 0), (-32768, 32767))
        self.assertEqual(next(a[2:4] for a in axes if a[0] == 2), (0, 65535))
        self.assertEqual(next(a[2:4] for a in axes if a[0] == 16), (-1, 1))


if __name__ == '__main__':
    unittest.main()
