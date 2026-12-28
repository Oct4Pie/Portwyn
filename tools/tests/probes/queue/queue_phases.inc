// SPDX-License-Identifier: MIT
// Reuse only completed DIRECT lists. Metal command buffers cannot be committed twice.
enum class Phase { Signal, Empty, Replay, Fresh, Record };
struct PhaseCase { const char *name; Phase mode; unsigned period; };

#ifdef PROBE_DX12
// Keep the stack sampler inside one operation. Discarded lists don't
// produce timings or results. Check the last list after the sampler stops.
static void profile_recording(Backend& b, unsigned batches) {
    std::puts("table_changes,lists,validated_seed");
    unsigned seed = 0;
    for (unsigned block = 0; block < 2; ++block) {
        b.period = block ? 1u : tiles;
        auto record = [&] {
            b.reset();
            b.record(0, 0, tiles, ++seed, 1, true);
        };
        for (unsigned i = 0; i < 6; ++i) record();
        checkpoint(2 * block);
        for (unsigned i = 0; i < batches * 10; ++i) record();
        checkpoint(2 * block + 1);
        b.submit(0, true);
        b.wait();
        validate(b, seed, 1);
        std::printf("%u,%u,%u\n", tiles / b.period, batches * 10, seed);
    }
}

#endif

static void measure_phases(Backend& b, unsigned repeats) {
    constexpr PhaseCase cases[] = {
#ifdef PROBE_DX12
        {"signal", Phase::Signal, 0}, {"empty", Phase::Empty, 0},
        {"replay-1", Phase::Replay, tiles}, {"replay-256", Phase::Replay, 1},
#endif
        {"fresh-1", Phase::Fresh, tiles}, {"fresh-256", Phase::Fresh, 1},
        {"record-1", Phase::Record, tiles}, {"record-256", Phase::Record, 1},
    };
    constexpr unsigned n = sizeof(cases) / sizeof(cases[0]);
    struct Time { double record, submit, wait; };
    std::vector<Time> times(repeats);
    bool sample = std::getenv("QUEUE_PROBE_SAMPLE") != nullptr;
    std::puts("api,block,pass,scenario,trial,calls,rounds,lists,submits,waits,record_us,submit_us,wait_us,total_us");
    unsigned sequence = 0;
    for (unsigned block = 0; block < 3 * n; ++block) {
        unsigned pass = block / n, i = block % n;
        auto c = cases[pass == 0 ? i : pass == 1 ? n - 1 - i : (i + n / 2) % n];
        b.period = c.period;
        bool replay = c.mode == Phase::Replay;
        bool record = c.mode == Phase::Fresh || c.mode == Phase::Record;
        bool enqueue = c.mode != Phase::Signal && c.mode != Phase::Record;
        bool wait = c.mode != Phase::Record;
        // Differentiate consecutive results on the same output and readback buffers.
        unsigned base = (block + 1) * (repeats + 16);
        b.reset();
        if (replay)
            for (unsigned k = 0; k < 2; ++k) b.record(k, 0, tiles, base + k, 1, true);
#ifdef PROBE_DX12
        if (c.mode == Phase::Empty) {
            DX_OK(b.lists[0]->Reset(b.allocator.Get(), nullptr));
            DX_OK(b.lists[0]->Close());
        }
#endif
        for (unsigned trial = 0; trial < repeats + 6; ++trial)
#ifdef PROBE_METAL
        @autoreleasepool
#endif
        {
            if (trial == 6 && sample) checkpoint(2 * block);
            unsigned slot = replay ? trial % 2 : 0;
            unsigned seed = base + (replay ? slot : trial);
            auto start = Clock::now();
            if (record) {
                b.reset();
                b.record(0, 0, tiles, seed, 1, true);
            }
            auto recorded = record ? Clock::now() : start;
            if (enqueue) b.submit(slot, true);
#ifdef PROBE_DX12
            if (c.mode == Phase::Signal) DX_OK(b.queue->Signal(b.fence.Get(), ++b.value));
#endif
            auto submitted = wait ? Clock::now() : recorded;
            if (wait) b.wait();
            auto done = wait ? Clock::now() : submitted;
            if (trial >= 6)
                times[trial - 6] = {micros(start, recorded), micros(recorded, submitted),
                                    micros(submitted, done)};
            if (enqueue && c.period) validate(b, seed, 1);
        }
        if (sample) checkpoint(2 * block + 1);
        if (!wait) {
            // This case deliberately discards every list except the last one.
            b.submit(0, true);
            b.wait();
            validate(b, base + repeats + 5, 1);
        }
        for (auto t : times)
            std::printf("%s,%u,%u,%s,%u,%u,%u,%u,%u,%u,%.3f,%.3f,%.3f,%.3f\n",
                        b.name, block, pass, c.name, ++sequence, c.period ? tiles : 0u,
                        unsigned(c.period != 0), unsigned(c.mode != Phase::Signal),
                        unsigned(enqueue), unsigned(wait),
                        t.record, t.submit, t.wait, t.record + t.submit + t.wait);
    }
}
