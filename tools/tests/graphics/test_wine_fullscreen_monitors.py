"""Run the patched monitor update against window managers with and without support for it."""
from pathlib import Path
import subprocess
import tempfile
import unittest


class FullscreenMonitors(unittest.TestCase):
    def test_only_a_supporting_window_manager_is_asked(self):
        patch = (Path(__file__).resolve().parents[3] / 'patches/proton-exp11'
                 / '0056-wine-fullscreen-monitors-support.patch')
        source = '\n'.join(line[1:] for line in patch.read_text().splitlines()
                           if line.startswith((' ', '+')))
        function = source[source.index('static void update_fullscreen_monitors'):
                          source.index('static BOOL use_kwin_hacks')]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'monitors'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=SETUP + function + CHECK, text=True, check=True)
            subprocess.run([exe], check=True, timeout=5)


SETUP = r"""
#include <assert.h>
#define FALSE 0
#define TRUE 1
#define x11drv_atom(name) 7
typedef int BOOL;
struct monitor_indices { unsigned long generation; long indices[4]; };
struct x11drv_win_data { struct { int visible; } rects; };
static int supported, asked;
static BOOL is_net_supported(int atom) { assert(atom == 7); return supported; }
static BOOL X11DRV_DisplayDevices_SupportEventHandlers(void) { return TRUE; }
static BOOL xinerama_get_fullscreen_monitors(const int *rect, unsigned long *generation, long *indices) { return *rect; }
static void window_set_monitors(struct x11drv_win_data *data, const struct monitor_indices *monitors, BOOL force) { asked++; }
"""

CHECK = r"""
int main(void) {
    struct x11drv_win_data data = {{1}};
    update_fullscreen_monitors(&data, FALSE);
    update_fullscreen_monitors(&data, TRUE);
    assert(asked == 0);
    supported = 1;
    update_fullscreen_monitors(&data, FALSE);
    assert(asked == 1);
    data.rects.visible = 0;
    update_fullscreen_monitors(&data, FALSE);
    assert(asked == 1);
}
"""
