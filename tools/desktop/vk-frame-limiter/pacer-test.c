/* SPDX-License-Identifier: MIT OR Apache-2.0 */
#include "pacer.h"
#include <assert.h>
#include <stdio.h>

int main(void)
{
    uint64_t next = 0;
    assert(portwyn_pace(&next, 100, 10) == 100 && next == 110);
    assert(portwyn_pace(&next, 103, 10) == 110 && next == 120);
    assert(portwyn_pace(&next, 114, 10) == 120 && next == 130);
    assert(portwyn_pace(&next, 130, 10) == 130 && next == 140);
    assert(portwyn_pace(&next, 141, 10) == 140 && next == 150);
    assert(portwyn_pace(&next, 10000, 10) == 9990 && next == 10000);
    assert(portwyn_pace(&next, 10001, 10) == 10000 && next == 10010);
    assert(portwyn_pace(&next, 10002, 0) == 10002 && next == 0);
    assert(portwyn_pace(&next, 10003, 10) == 10003 && next == 10013);

    /* One late frame: the next is on the old cadence, not a period after. */
    next = 0;
    portwyn_pace(&next, 100, 10);
    assert(portwyn_pace(&next, 110, 10) == 110);
    assert(portwyn_pace(&next, 124, 10) == 120);
    assert(portwyn_pace(&next, 125, 10) == 130);
    assert(portwyn_pace(&next, 131, 10) == 140 && next == 150);

    /* Always just late: no wait and no lost time. */
    next = 0;
    portwyn_pace(&next, 100, 10);
    for (uint64_t n = 1; n < 100; ++n)
        assert(portwyn_pace(&next, 101 + n * 10, 10) == 100 + n * 10);

    /* Slower than the limit: never a wait, whatever the phase. */
    next = 0;
    for (uint64_t now = 100; now < 5000; now += 13)
        assert(portwyn_pace(&next, now, 10) <= now);

    /* After any pause there is at most one extra frame. */
    for (uint64_t pause = 1; pause < 100; ++pause) {
        next = 0;
        portwyn_pace(&next, 100, 10);
        uint64_t now = 110 + pause, first = now;
        portwyn_pace(&next, now, 10);
        for (uint64_t n = 1; n < 20; ++n) {
            uint64_t target = portwyn_pace(&next, now, 10);
            if (target > now) now = target;
            assert(now - first >= (n - 1) * 10 && now - first <= n * 10);
        }
    }
    puts("pacer: arithmetic, late frame, always late, slow and pause cases passed");
}
