"""The shipped labwc, theme and window bridge against real X11 windows, headless.

scripts/check/check-guest-container runs this in the runtime image.
"""
import ctypes as C
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
LABWC = os.environ.get('PORTWYN_TEST_LABWC')
BORDERLESS = (2, 0, 0, 0, 0)


class SizeHints(C.Structure):
    _fields_ = [('flags', C.c_long)] + [(name, C.c_int) for name in (
        'x', 'y', 'width', 'height', 'min_width', 'min_height', 'max_width', 'max_height', 'width_inc', 'height_inc',
        'min_aspect_x', 'min_aspect_y', 'max_aspect_x', 'max_aspect_y', 'base_width', 'base_height', 'gravity')]


class ClassHint(C.Structure):
    _fields_ = [('name', C.c_char_p), ('klass', C.c_char_p)]


class Windows:
    """X11 clients that ask for a position and a fixed size, as Wine's windows do."""
    def __init__(self, display):
        self.x = C.CDLL('libX11.so.6')
        self.x.XOpenDisplay.restype = C.c_void_p
        for name in ('XDefaultRootWindow', 'XCreateSimpleWindow', 'XInternAtom'):
            getattr(self.x, name).restype = C.c_ulong
        self.display = C.c_void_p(self.x.XOpenDisplay(display.encode()))
        self.root = C.c_ulong(self.x.XDefaultRootWindow(self.display))

    def screen(self):
        return self.x.XDisplayWidth(self.display, 0), self.x.XDisplayHeight(self.display, 0)

    def show(self, width, height, *, app='game.exe', motif=None, owner=None):
        window = C.c_ulong(self.x.XCreateSimpleWindow(self.display, self.root, 0, 0, width, height, 0, 0, 0))
        self.x.XStoreName(self.display, window, app.encode())
        self.x.XSetClassHint(self.display, window, C.byref(ClassHint(app.encode(), app.encode())))
        # PPosition, PSize, PMinSize, PMaxSize
        self.x.XSetWMNormalHints(self.display, window, C.byref(SizeHints(
            flags=4 | 8 | 16 | 32, width=width, height=height, min_width=width, min_height=height,
            max_width=width, max_height=height)))
        if motif:
            atom = C.c_ulong(self.x.XInternAtom(self.display, b'_MOTIF_WM_HINTS', 0))
            self.x.XChangeProperty(self.display, window, atom, atom, 32, 0, (C.c_ulong * 5)(*motif), 5)
        if owner:
            self.x.XSetTransientForHint(self.display, window, owner)
        self.x.XMapWindow(self.display, window)
        self.x.XSync(self.display, 0)
        return window

    def geometry(self, window):
        """(x, y, width, height) of the client area on the screen, once it stops changing."""
        last, same = None, 0
        for _ in range(100):
            root, child, x, y = C.c_ulong(), C.c_ulong(), C.c_int(), C.c_int()
            width, height, border, depth = (C.c_uint() for _ in range(4))
            self.x.XGetGeometry(self.display, window, *map(C.byref, (root, x, y, width, height, border, depth)))
            self.x.XTranslateCoordinates(self.display, window, self.root, 0, 0, C.byref(x), C.byref(y), C.byref(child))
            now = x.value, y.value, width.value, height.value
            same = same + 1 if now == last else 0
            if same >= 5:
                return now
            last = now
            time.sleep(.1)
        raise AssertionError(f'window never settled: {last}')

    def close(self, window):
        self.x.XDestroyWindow(self.display, window)
        self.x.XSync(self.display, 0)


@unittest.skipUnless(sys.platform == 'linux' and LABWC, 'needs the runtime image: scripts/check/check-guest-container')
class LabwcFrameTests(unittest.TestCase):
    def start(self, scale, native):
        """A 1280x720 desktop at `scale`; X11 programs see it `native` times larger."""
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        home = Path(directory.name)
        themes = Path('/usr/share/themes')
        subprocess.run([sys.executable, str(ROOT / 'tools/build/build-openbox-theme.py'),
                        str(ROOT / 'guest/runtime/openbox-themerc'), str(themes)], check=True)
        config = home / 'config'
        config.mkdir()
        shutil.copy(ROOT / 'guest/runtime/labwc-rc.xml', config / 'rc.xml')
        (config / 'autostart').write_text(f'echo "$DISPLAY $WAYLAND_DISPLAY" > {home}/ready\n')
        env = dict(os.environ, XDG_RUNTIME_DIR=str(home), XDG_CONFIG_HOME=str(home), XDG_CACHE_HOME=str(home),
                   WLR_BACKENDS='headless', WLR_RENDERER='pixman', WLR_HEADLESS_OUTPUTS='1',
                   PORTWYN_XWAYLAND_NATIVE_SCALE=str(native))
        env.pop('WAYLAND_DISPLAY', None)
        log = open(home / 'log', 'w+')
        self.addCleanup(log.close)
        compositor = subprocess.Popen([LABWC, '-C', str(config)], env=env, stdout=log, stderr=log)
        self.addCleanup(compositor.wait, 10)
        self.addCleanup(compositor.terminate)
        ready = home / 'ready'
        for _ in range(200):
            if ready.exists() and ready.read_text().strip():
                break
            time.sleep(.1)
        else:
            log.seek(0)
            self.fail(log.read())
        display, wayland = ready.read_text().split()
        env.update(DISPLAY=display, WAYLAND_DISPLAY=wayland)
        environment = patch.dict(os.environ, env)
        environment.start()
        self.addCleanup(environment.stop)
        subprocess.run(['wlr-randr', '--output', 'HEADLESS-1', '--scale', str(scale), '--custom-mode',
                        f'{int(1280 * scale)}x{int(720 * scale)}'], check=True)
        windows = Windows(display)
        for _ in range(50):
            if windows.screen() == (1280 * native, 720 * native):
                break
            time.sleep(.1)
            windows = Windows(display)
        self.assertEqual(windows.screen(), (1280 * native, 720 * native))
        loader = SourceFileLoader('window_control', str(ROOT / 'guest/runtime/portwyn-window-control'))
        control = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(control)
        return windows, control

    def test_games_that_do_not_fit_become_fullscreen_at_every_scale(self):
        for scale, native in ((1, 1), (1.5, 1), (2, 1), (2, 2)):
            with self.subTest(scale=scale, native=native):
                windows, control = self.start(scale, native)
                title = control.titlebar_height()
                self.assertEqual(title, 37 * native)
                whole = 720 * native - title
                bridge = control.Bridge()
                self.addCleanup(bridge.sock.close)

                def shown(*size, **options):
                    """The size labwc gives the window, and where the bridge leaves it."""
                    window = windows.show(*size, **options)
                    opened = windows.geometry(window)
                    for _ in range(6):
                        bridge.request({'action': 'list'})
                        time.sleep(.1)
                    left = windows.geometry(window)
                    return window, opened, left

                screen = (0, 0, 1280 * native, 720 * native)
                for size, options, whole_screen in (
                        ((800, whole), {}, False), ((800, whole + 1), {}, True),
                        ((1280 * native, 720 * native), {}, True),
                        ((1280 * native, 720 * native), dict(motif=BORDERLESS), True),
                        ((800, 720 * native), dict(motif=BORDERLESS), False)):
                    window, opened, left = shown(*size, **options)
                    top = 0 if options else title
                    self.assertEqual((opened[1], opened[2:]), (top, size), options)
                    self.assertEqual(left, screen if whole_screen else opened, (size, options))
                    windows.close(window)
                # A dialog stays a window; other programs still open inside the desktop.
                owner, _, _ = shown(400, 300)
                dialog, _, left = shown(600, 720 * native, owner=owner)
                self.assertEqual(left[2:], (600, 720 * native))
                windows.close(dialog)
                _, opened, left = shown(800, 720 * native, app='steam')
                self.assertLessEqual(opened[1] + opened[3], 720 * native)
                self.assertEqual(left, opened)
                self.doCleanups()


if __name__ == '__main__':
    unittest.main()
