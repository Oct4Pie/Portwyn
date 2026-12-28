/* SPDX-License-Identifier: MIT OR Apache-2.0 */
#ifndef PORTWYN_FRAME_PACER_H
#define PORTWYN_FRAME_PACER_H
#include <stdint.h>

/* Nanoseconds on CLOCK_MONOTONIC. Zero is unlimited. The first frame is
 * free; the next ones keep the absolute cadence, including render/present time
 * and sleep overshoot. A late frame's delay is made up, but one period at most:
 * a game close to the limit keeps its rate, and after a pause there is one
 * extra frame and no burst. */
static inline uint64_t portwyn_pace(uint64_t *next, uint64_t now, uint64_t period)
{
    if (!period) {
        *next = 0;
        return now;
    }
    uint64_t target = *next;
    if (!target)
        target = now;
    else if (now > target + period)
        target = now - period;
    *next = target + period;
    return target;
}
#endif
