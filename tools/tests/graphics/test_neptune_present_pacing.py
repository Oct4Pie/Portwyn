"""Neptune's Present pacing (0018) keeps the cadence of the frame limiter layer."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
PATCH = ROOT / 'patches/neptune/0018-present-pacing.patch'
START = 'uint64_t\nnpt_gsc_pace(struct npt_guest_swapchain_common *c, UINT sync_interval)\n{'
FIXTURE = r'''
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "pacer.h"
typedef unsigned UINT;
struct npt_guest_swapchain_common { uint64_t next_present_ns; };
static struct { uint32_t frame_rate; } npt_env;
static uint64_t now_ns;
#define npt_profile_now_ns() now_ns
#define npt_gsc_display_period_ns(c, now) ((void)(c), (void)(now), 1000000000ull / 60)
@PACE@
static void run(UINT interval, uint32_t limit, uint64_t period)
{
   struct npt_guest_swapchain_common c = {0};
   uint64_t next = 0;
   npt_env.frame_rate = limit;
   now_ns = 1000000000;
   for (unsigned n = 0; n < 5000; ++n) {
      /* 9 to 21 ms of work, and a pause now and then. */
      now_ns += 9000000 + (n * 7919u % 13) * 1000000 + (n % 500 == 499) * 300000000ull;
      const uint64_t deadline = npt_gsc_pace(&c, interval);
      assert(deadline == portwyn_pace(&next, now_ns, period));
      if (deadline > now_ns)
         now_ns = deadline;
   }
}
int main(void)
{
   run(1, 0, 1000000000ull / 60);
   run(2, 0, 2 * (1000000000ull / 60));
   run(0, 60, 1000500000ull / 60);
   run(1, 30, 1000500000ull / 30);

   /* A shorter interval doesn't wait for the longer one's place. */
   struct npt_guest_swapchain_common c = {0};
   npt_env.frame_rate = 0;
   npt_gsc_pace(&c, 4);
   assert(npt_gsc_pace(&c, 1) == now_ns);
   assert(npt_gsc_pace(&c, 0) == 0 && c.next_present_ns == 0);
   return 0;
}
'''


class NeptunePresentPacing(unittest.TestCase):
    def test_same_cadence_as_the_frame_limiter(self):
        added = '\n'.join(line[1:] for line in PATCH.read_text().splitlines() if line.startswith('+'))
        start = added.index(START)
        pace = added[start:added.index('\n}\n', start) + 3]
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'pacing.c'
            source.write_text(FIXTURE.replace('@PACE@', pace))
            program = Path(directory) / 'pacing'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-I',
                            str(ROOT / 'tools/desktop/vk-frame-limiter'), str(source), '-o', str(program)], check=True)
            subprocess.run([str(program)], check=True)


if __name__ == '__main__':
    unittest.main()
