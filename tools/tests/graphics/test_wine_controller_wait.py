"""Run the Exp11 Wine SDL loop with a scripted hotplug and timeout sequence."""
from pathlib import Path
import subprocess
import tempfile
import unittest


class ControllerWait(unittest.TestCase):
    def test_idle_hotplug_connected_and_enumeration_error(self):
        patch = (Path(__file__).resolve().parents[3] / 'patches/proton-exp11'
                 / '0030-winebus-idle-controller-wait.patch')
        # Reconstruct the new side of the loop, including unchanged context.
        source = '\n'.join(line[1:] for line in patch.read_text().splitlines()
                           if line.startswith((' ', '+')))
        loop = source[source.index('    for (;;)'):source.index('    TRACE(')]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'wait'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=SETUP + loop + CHECK, text=True, check=True)
            subprocess.run([exe], check=True, timeout=5)


SETUP = r"""
#include <assert.h>
#include <stddef.h>

enum { NONE, ADD, AXIS, REMOVE, QUIT, STATUS_PENDING };
static const int quit_event = QUIT;
typedef struct { int type; } SDL_Event;
static int event_queue, result, sleeps, effects, received;
static size_t step;
static const struct { int count, timeout, event; } plan[] = {
    {0, 0, NONE}, {0, 0, ADD}, {1, 10, AXIS}, {1, 10, NONE},
    {1, 10, REMOVE}, {-1, 10, NONE}, {0, 0, QUIT}
};
static int bus_event_queue_pop(int *q, int ignored) { return *q; }
static int pSDL_NumJoysticks(void) {
    assert(step < sizeof(plan) / sizeof(plan[0]));
    return plan[step].count;
}
static int pSDL_WaitEventTimeout(SDL_Event *event, int timeout) {
    assert(timeout == plan[step].timeout);
    event->type = plan[step++].event;
    return event->type != NONE;
}
static void process_device_event(SDL_Event *event) {
    assert(event->type == ++received);
}
static void usleep(int delay) {
    assert(step == 1 && delay == 10000);
    sleeps++;
}
static void check_all_devices_effects_state(void) { effects++; }
static int wait_for_event(void) {
    SDL_Event event;
"""

CHECK = r"""
    return 0;
}
int main(void) {
    event_queue = 1;
    assert(wait_for_event() == STATUS_PENDING && step == 0);
    event_queue = 0;
    assert(wait_for_event() == 0 && step == 7);
    assert(received == 3 && sleeps == 1 && effects == 2);
}
"""

