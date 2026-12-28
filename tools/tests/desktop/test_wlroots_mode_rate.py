"""Check the refresh rate that a custom mode's pixel clock gives a timer-driven vblank."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


class ModeRate(unittest.TestCase):
    def test_clock_stays_just_below_the_requested_rate(self):
        patch = (ROOT / 'patches/wlroots/0013-drm-custom-mode-rate.patch').read_text()
        added = '\n'.join(line[1:] for line in patch.splitlines() if line.startswith('+\t'))
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'rate'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=PROGRAM.replace('PATCH', added), text=True, check=True)
            subprocess.run([exe], check=True)


# Totals from CVT for 1088x612, 1280x720, 1920x1080, 2856x1606 and 5120x2880.
PROGRAM = r"""
#include <assert.h>
#include <stdint.h>
struct mode { uint32_t clock, vrefresh; uint16_t htotal, vtotal; };
static struct mode rate(uint16_t h, uint16_t v, int32_t refresh) {
    struct { struct mode mode; } value = {{74500, 60, h, v}}, *state = &value;
PATCH
    return state->mode;
}
int main(void) {
    static const uint16_t totals[][2] = {{1408, 636}, {1664, 748}, {2576, 1120}, {3856, 1665}, {6976, 2984}};
    static const int32_t rates[] = {30000, 60000, 75000, 120000, 144000};
    for (int i = 0; i < 5; i++) for (int j = 0; j < 5; j++) {
        struct mode m = rate(totals[i][0], totals[i][1], rates[j]);
        double hz = m.clock * 1000.0 / m.htotal / m.vtotal, want = rates[j] / 1000.0;
        double low = (want - hz) / want * 1e6;
        assert(low >= 199 && low < 250);
        assert(m.vrefresh == (uint32_t)(rates[j] / 1000));
    }
    assert(rate(1664, 748, 0).clock == 74500);
}
"""
