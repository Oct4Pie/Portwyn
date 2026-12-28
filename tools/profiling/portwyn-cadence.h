// Developer frame-generation probe. Input timestamps are in monotonic seconds.
#pragma once
#include <math.h>
#include <stdbool.h>

typedef struct {
    double start, recent, hz;
    unsigned samples, target;
} Cadence;

static inline unsigned outputRate(double hz, unsigned display, unsigned previous) {
    // Leave margin for timestamp noise near each tier boundary. Don't trade
    // native frames for interpolated ones when the screen has little space.
    if (hz < 13 || hz > 65) return 0;
    if (display >= 120 && hz >= (previous == 120 ? 38 : 40)) return 120;
    if (display >= 60 && hz >= (previous == 60 ? 19 : 20) && hz <= 48) return 60;
    if (display >= 30 && hz <= 24) return 30;
    return 0;
}

static inline unsigned observeCadence(Cadence *c, double t, unsigned display) {
    if (!isfinite(t) || t <= c->recent || t - c->recent > .12 || c->target > display)
        *c = (Cadence){0};
    if (!isfinite(t)) return 0;
    c->recent = t;
    if (!c->samples) c->start = t;
    if (++c->samples == 13) {
        c->hz = 12 / (t - c->start);
        c->target = outputRate(c->hz, display, c->target);
        c->start = t;
        c->samples = 1;
    }
    return c->target;
}

typedef struct {
    double remainder;
    unsigned target;
} PhaseClock;

// Real frames occupy the last slot during interpolation. At 120 Hz an
// opt-in predictor can show the real frame first and project at most two
// more refreshes. Avoid longer prediction horizons on slower displays.
static inline bool predictFirst(bool requested, unsigned target, double source) {
    return requested && target == 120 && source >= 38;
}

// A phase of 1 is the new real frame. Use the same motion field for all
// other slots, including future samples when the real frame leads.
static inline float slotPhase(int slot, int slots, bool predict) {
    return predict ? 1.f + (float)slot / slots : (float)(slot + 1) / slots;
}

// Count the output slots that elapsed since the last real image. Keep one
// for the incoming real frame. Never repay missed slots after a stall.
static inline int planSlots(PhaseClock *clock, unsigned target, double dt) {
    if (!target || dt <= 0 || !isfinite(dt) || dt * target > 4.5 || target != clock->target) {
        *clock = (PhaseClock){.target=target};
        return 1;
    }
    double slots = dt * target + clock->remainder;
    // At 30 -> 60, one tick of 120 Hz arrival jitter looks like half
    // an output slot. Favor doubling until the accumulated error is
    // close to a whole slot. Sustained fractional rates still catch up.
    double tolerance = target < 120 ? .9 : .5;
    int count = fabs(slots - 2) < tolerance ? 2 : (int)floor(slots + .5);
    // Guest delivery can alternate between four and two display ticks
    // at 40 fps. Keep one tick of credit across the three-slot ceiling
    // so these pairs can still display three images each. Bound it even
    // when the source falls below the target range.
    clock->remainder = fmin(1.5, fmax(-tolerance, slots - (count > 3 ? 3 : count)));
    return count < 1 ? 1 : count > 3 ? 3 : count;
}
