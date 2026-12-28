#include "portwyn-cadence.h"
#include <assert.h>
#include <stdio.h>

static void run(int input, unsigned display, unsigned expected) {
    Cadence cadence = {0};
    PhaseClock phase = {0};
    double t = 4;
    for (int i = 0; i <= 12; i++) {
        unsigned rate = observeCadence(&cadence, t, display);
        assert(rate == (i == 12 ? expected : 0));
        t += 1. / input;
    }
    assert(planSlots(&phase, expected, 1. / input) == 1);
    int count = 0;
    for (int i = 0; i < input * 5; i++) {
        unsigned target = observeCadence(&cadence, t, display);
        assert(target == expected);
        int slots = planSlots(&phase, target, 1. / input);
        assert(slots >= 1 && slots <= 3);
        count += slots;
        t += 1. / input;
    }
    printf("source=%d display=%u output=%g\n", input, display, count / 5.);
    assert(count == 5 * (expected ? (int)expected : input));
    assert(observeCadence(&cadence, t + .25, display) == 0);
    assert(planSlots(&phase, expected, .25) == 1);
}

int main(void) {
    assert(!predictFirst(false, 120, 55));
    assert(!predictFirst(true, 60, 45));
    assert(!predictFirst(true, 120, 37));
    assert(predictFirst(true, 120, 40));
    assert(slotPhase(0, 2, true) == 1.f);
    assert(slotPhase(1, 2, true) == 1.5f);
    assert(slotPhase(0, 2, false) == .5f);
    assert(slotPhase(1, 2, false) == 1.f);
    for (int slots = 1; slots <= 3; slots++) {
        for (int lead = 0; lead <= 1; lead++) {
            int real = 0;
            float previous = 0;
            for (int i = 0; i < slots; i++) {
                float phase = slotPhase(i, slots, lead);
                assert(phase > previous && phase < 1.67f);
                real += phase == 1.f;
                previous = phase;
            }
            assert(real == 1);
        }
    }
    run(15, 120, 30);
    run(24, 120, 60);
    run(30, 120, 60);
    run(45, 120, 120);
    run(55, 120, 120);
    run(60, 120, 120);
    run(55, 60, 0);
    run(45, 60, 60);
    run(24, 60, 60);
    run(10, 120, 0);
    run(90, 120, 0);
    assert(outputRate(39, 120, 120) == 120);
    assert(outputRate(39, 120, 60) == 60);
    assert(outputRate(20, 30, 0) == 30);
    Cadence c = {0};
    for (int i = 0; i < 14; i++) observeCadence(&c, 8. + i / 50., 120);
    assert(c.target == 120);
    assert(!observeCadence(&c, 8.28, 60));
    assert(!observeCadence(&c, 8., 60));
    PhaseClock phase = {.target = 120};
    for (int i = 0; i < 20; i++) {
        assert(planSlots(&phase, 120, 4. / 120) == 3);
        assert(planSlots(&phase, 120, 2. / 120) == 3);
    }
    for (int i = 0; i < 20; i++) assert(planSlots(&phase, 120, 4. / 120) == 3);
    assert(planSlots(&phase, 120, .2) == 1);
    assert(planSlots(&phase, 120, 2. / 120) == 2);
    assert(planSlots(&phase, 60, 1. / 30) == 1);
    for (int i = 0; i < 30; i++) {
        // The extra display tick on one arrival is paid back on the next.
        assert(planSlots(&phase, 60, 5. / 120) == 2);
        assert(planSlots(&phase, 60, 3. / 120) == 2);
        assert(planSlots(&phase, 60, 3. / 120) == 2);
        assert(planSlots(&phase, 60, 5. / 120) == 2);
    }
    // A genuine change to 24 fps needs alternating two and three outputs.
    int outputs = 0;
    for (int i = 0; i < 24; i++) outputs += planSlots(&phase, 60, 1. / 24);
    assert(outputs == 60);
}
