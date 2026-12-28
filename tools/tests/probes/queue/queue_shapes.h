// SPDX-License-Identifier: MIT
// Keep output and list boundaries fixed when changing the number of API calls.
static void checkpoint(unsigned sequence);

struct Shape {
    const char *label;
    unsigned lists, submits;
    bool draw = false, alternate = false;
    unsigned calls = tiles, rounds = 1;
    bool serial = false, interleave = false;
#ifdef PROBE_SCALE
    ScaleState state{};
#endif
#if defined(PROBE_PACK) || defined(PROBE_BUNDLES)
    bool secondary = false;
    unsigned passes = 1;
#endif
};

static constexpr Shape shapes[] = {
#ifdef PROBE_ROOTS
#define ROOT_CASE(label, kind) {label, 1, 1, true, false, mixDraws, 1, false, false, \
    {Switches::Even, true, ScaleState::Lookup::Always, RootCase::kind}}
    ROOT_CASE("static", Static),
    ROOT_CASE("rewrite", Rewrite),
    ROOT_CASE("rotate", Rotate),
    ROOT_CASE("resend", Resend),
    ROOT_CASE("switch", Switch),
    ROOT_CASE("spread", Spread),
#undef ROOT_CASE
#elif defined(PROBE_ADDRESSES)
    {"created", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Even, true, ScaleState::Lookup::Created}},
    {"first-use", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Even, true, ScaleState::Lookup::FirstUse}},
    {"always", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Even, true, ScaleState::Lookup::Always}},
#elif defined(PROBE_MIX)
    {"stable", 1, 1, true, false, mixDraws},
    {"push", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Fixed, true}},
    {"even", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Even}},
    {"even-push", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Even, true}},
    {"cluster", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Cluster}},
    {"cluster-push", 1, 1, true, false, mixDraws, 1, false, false, {Switches::Cluster, true}},
#elif defined(PROBE_BINDINGS)
    {"stable", 1, 1, true, false, 5000},
    {"bind-only", 1, 1, true, false, 5000, 1, false, false, {0, 0, true}},
    {"rewrite-only", 1, 1, true, false, 5000, 1, false, false, {0, 0, false, true}},
    {"rebind", 1, 1, true, false, 5000, 1, false, false, {0, 0, true, true}},
    {"push-16", 1, 1, true, false, 5000, 1, false, false, {0, 16}},
    {"push", 1, 1, true, false, 5000, 1, false, false, {0, 1}},
    {"bind-push", 1, 1, true, false, 5000, 1, false, false, {0, 1, true}},
    {"switch", 1, 1, true, false, 5000, 1, false, false, {1}},
    {"switch-push", 1, 1, true, false, 5000, 1, false, false, {1, 1}},
#elif defined(PROBE_SCALE)
    {"draw-1", 1, 1, true, false, 1},
    {"draw-100", 1, 1, true, false, 100},
    {"draw-1000", 1, 1, true, false, 1000},
    {"draw-5000", 1, 1, true, false, 5000},
    {"draw-10000", 1, 1, true, false, 10000},
    {"rebind", 1, 1, true, false, 5000, 1, false, false, {0, 0, true, true}},
    {"push", 1, 1, true, false, 5000, 1, false, false, {0, 1}},
    {"switch-16", 1, 1, true, false, 5000, 1, false, false, {16}},
    {"switch", 1, 1, true, false, 5000, 1, false, false, {1}},
    {"switch-push", 1, 1, true, false, 5000, 1, false, false, {1, 1}},
#else
    {"compute", 1, 1},
#ifdef PROBE_BUNDLES
    {"compute-batch", 32, 1},
    {"compute-bundles", 32, 1, false, false, tiles, 1, false, false, true},
    {"draw-rows", 1, 1, true},
    {"draw-batch", 32, 1, true},
    {"draw-bundles", 32, 1, true, false, tiles, 1, false, false, true},
#elif defined(PROBE_PACK)
    {"compute-batch", 32, 1},
    {"compute-secondary", 32, 1, false, false, tiles, 1, false, false, true},
    {"draw-inline", 1, 1, true},
    {"draw-batch", 32, 1, true, false, tiles, 1, false, false, false, 32},
    {"draw-passes", 1, 1, true, false, tiles, 1, false, false, false, 32},
    {"draw-secondary", 32, 1, true, false, tiles, 1, false, false, true, 32},
    {"draw-fused", 32, 1, true, false, tiles, 1, false, false, true},
#else
    {"compute-heavy", 1, 1, false, false, tiles, 256},
    {"compute-batch", 32, 1},
    {"compute-four", 32, 4},
    {"compute-split", 32, 32},
    {"compute-stream", 32, 32, false, false, tiles, 1, false, true},
    {"compute-drain", 32, 32, false, false, tiles, 1, true, true},
#ifndef PROBE_VK
    {"draw-full", 1, 1, true, false, 1},
    {"draw-rows", 1, 1, true},
    {"draw-switch", 1, 1, true, true},
    {"draw-batch", 32, 1, true},
    {"draw-four", 32, 4, true},
    {"draw-split", 32, 32, true},
#endif
#endif
#endif
};

struct ShapeTime {
    unsigned seed;
    double record = 0, submit = 0, wait = 0;
};

static ShapeTime trial(Backend& b, const Shape& s, unsigned seed) {
#ifdef PROBE_METAL
    @autoreleasepool {
#endif
    ShapeTime t{seed};
#ifdef PROBE_SCALE
    b.state = s.state;
#endif
    unsigned perList = s.calls / s.lists, perCall = s.lists / s.submits;
    auto origin = Clock::now();
#ifdef PROBE_METAL
    b.encodersPerBuffer = perCall;
#endif
#if defined(PROBE_PACK) || defined(PROBE_BUNDLES)
    b.pack = s.secondary;
#endif
    b.reset();
    auto record = [&](unsigned i) {
        bool last = i + 1 == s.lists;
#ifdef PROBE_PACK
        if (s.draw) {
            b.recordDraw(i, perList, seed, s.passes, last);
            return;
        }
#endif
#ifndef PROBE_VK
        if (s.draw)
            b.draw(i, i * perList, perList, seed, s.alternate, last, s.calls);
        else
#endif
            b.record(i, i * perList, perList, seed, s.rounds, last);
    };
    if (!s.interleave)
        for (unsigned i = 0; i < s.lists; ++i) record(i);
    for (unsigned j = 0; j < s.submits; ++j) {
        bool drain = s.serial || j + 1 == s.submits;
        if (s.interleave) record(j);
        auto recorded = Clock::now();
        b.submit(j * perCall, drain, perCall);
        auto submitted = Clock::now();
        auto done = submitted;
        if (drain) {
            b.wait();
            done = Clock::now();
        }
        t.record += micros(origin, recorded);
        t.submit += micros(recorded, submitted);
        t.wait += micros(submitted, done);
        origin = done;
    }
    validate(b, seed, s.rounds, s.calls);
    return t;
#ifdef PROBE_METAL
    }
#endif
}

static void measure_shapes(Backend& b, unsigned repeats) {
    constexpr unsigned n = sizeof(shapes) / sizeof(shapes[0]);
    std::vector<ShapeTime> times(repeats);
    bool sample = std::getenv("QUEUE_PROBE_SAMPLE") != nullptr;
    // A focused run is for profilers only. Never feed it to the matrix collector.
    const char *focus = std::getenv("QUEUE_PROBE_FOCUS");
    REQUIRE(!focus || !sample);
    unsigned seed = 0, block = 0;
    std::puts("api,block,pass,scenario,trial,calls,rounds,lists,submits,waits,record_us,submit_us,wait_us,total_us");
    for (auto& s : shapes)
        for (unsigned k = 0; k < 5; ++k) trial(b, s, ++seed);
    // Reverse order and then rotate to expose warming, throttling and order effects.
    for (unsigned pass = 0; pass < 3; ++pass) {
        for (unsigned i = 0; i < n; ++i, ++block) {
            auto& s = shapes[pass == 0 ? i : pass == 1 ? n - 1 - i : (i + n / 2) % n];
            if (focus && std::strcmp(focus, s.label)) continue;
            if (sample) checkpoint(block * 2);
            for (auto& t : times) t = trial(b, s, ++seed);
            if (sample) checkpoint(block * 2 + 1);
            for (auto& t : times)
                std::printf("%s,%u,%u,%s,%u,%u,%u,%u,%u,%u,%.3f,%.3f,%.3f,%.3f\n",
                    b.name, block, pass, s.label, t.seed, s.calls, s.rounds, s.lists, s.submits,
                    s.serial ? s.submits : 1, t.record, t.submit, t.wait, t.record + t.submit + t.wait);
            REQUIRE(std::fflush(stdout) == 0);
        }
    }
    REQUIRE(seed > 5 * n);
}
