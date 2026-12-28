// SPDX-License-Identifier: MIT
// Independent tiles per sample. Validate on the CPU after the final fence.
#include <algorithm>
#include <array>
#include <cstring>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <thread>
#include <vector>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <sys/resource.h>
#endif

#define REQUIRE(x) do { if (!(x)) { std::fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #x); std::exit(2); } } while (0)
using Clock = std::chrono::steady_clock;
#ifdef PROBE_SCALE
#include "queue_scale.h"
#elif defined(PROBE_TABLES)
constexpr unsigned tiles = 256, lanes = 64, words = tiles * lanes;
#else
constexpr unsigned tiles = 32, lanes = 64, words = tiles * lanes;
#endif

static double micros(Clock::time_point start, Clock::time_point end) {
    return std::chrono::duration<double, std::micro>(end - start).count();
}

#if !defined(PROBE_SHAPES) && !defined(PROBE_HANDOFF)
static double process_cpu_us() {
#ifdef _WIN32
    FILETIME c, e, k, u;
    REQUIRE(GetProcessTimes(GetCurrentProcess(), &c, &e, &k, &u));
    auto ticks = [](FILETIME t) { return (uint64_t(t.dwHighDateTime) << 32) | t.dwLowDateTime; };
    return (ticks(k) + ticks(u)) / 10.0;
#else
    rusage r{};
    REQUIRE(getrusage(RUSAGE_SELF, &r) == 0);
    return 1e6 * (r.ru_utime.tv_sec + r.ru_stime.tv_sec) + r.ru_utime.tv_usec + r.ru_stime.tv_usec;
#endif
}

#endif

#if defined(PROBE_METAL)
#include "queue_shapes_metal.h"
#elif defined(PROBE_VK)
#include "queue_probe_vk.h"
#elif defined(PROBE_GL)
#include "queue_probe_gl.h"
#elif defined(PROBE_DX12)
#include "queue_probe_dx12.h"
#else
#error Choose PROBE_VK, PROBE_GL or PROBE_DX12
#endif

static void validate(Backend& backend, unsigned seed, unsigned rounds, unsigned calls = 1) {
    const uint32_t *output = backend.read();
#ifndef PROBE_SCALE
    (void)calls;
#endif
    for (unsigned j = 0; j < words; j++) {
        uint32_t x = seed + j;
#ifdef PROBE_SCALE
        // Invert the partition independently to catch gaps and off-by-one draws.
        unsigned owner = ((j + 1) * calls - 1) / words;
        auto state = backend.state;
#ifdef PROBE_MIX
        REQUIRE(calls == mixDraws);
        if (state.pushes) x += std::min(owner, calls - 2);
        unsigned group = 0;
        if (state.order == Switches::Even) group = owner * mixBinds / calls;
        if (state.order == Switches::Cluster) {
            const unsigned start = (calls - mixBinds) / 2;
            group = std::clamp(owner, start, start + mixBinds - 1) - start;
        }
        if (group % 2) x += 7;
#else
        if (state.pushPeriod) x += owner - owner % state.pushPeriod;
        if (state.period && (owner / state.period) % 2) x += 7;
#endif
#endif
        for (unsigned k = 0; k < rounds; k++)
            x = (x ^ (x >> 13)) * 1664525u + 1013904223u;
        if (x != output[j]) {
            std::fprintf(stderr, "seed=%u index=%u expected=%u observed=%u\n", seed, j, x, output[j]);
            std::exit(3);
        }
    }
}

#if defined(PROBE_SHAPES)
#include "queue_shapes.h"
#elif defined(PROBE_LOCK)
#if !defined(PROBE_VK) || defined(PROBE_TIMESTAMPS)
#error Queue lock mode uses Vulkan without GPU queries
#endif
#include "queue_probe_lock.h"
#elif !defined(PROBE_HANDOFF)
struct Case { unsigned groups, rounds; bool serial; };
struct Result {
    Case test;
    unsigned seed;
    double cpu, total, record, submit, wait, device;
};

static Result run(Backend& backend, Case test, unsigned seed) {
#ifdef PROBE_METAL
    @autoreleasepool {
#endif
    Result r{test, seed, 0, 0, 0, 0, 0, -1};
    const unsigned batch = tiles / test.groups;
    auto cpu = process_cpu_us();
    auto start = Clock::now();
    backend.reset();
    auto before = start;
    for (unsigned i = 0; i < test.groups; ++i) {
        auto last = i + 1 == test.groups;
        bool drain = last || test.serial;
        backend.record(i, i * batch, batch, seed, test.rounds, last);
        auto recorded = Clock::now();
        backend.submit(i, drain);
        auto submitted = Clock::now();
        if (drain) backend.wait();
        auto done = Clock::now();
        r.record += micros(before, recorded);
        r.submit += micros(recorded, submitted);
        r.wait += micros(submitted, done);
        before = done;
    }
    r.total = micros(start, before);
    r.cpu = process_cpu_us() - cpu;

    // Every invocation changes its output each trial. A stale read cannot pass.
    validate(backend, seed, test.rounds);
#ifdef PROBE_TIMESTAMPS
    r.device = backend.elapsed();
#endif
    return r;
#ifdef PROBE_METAL
    }
#endif
}
#endif

#if defined(PROBE_BLOCKS) || defined(PROBE_SHAPES) || defined(PROBE_TABLES) || defined(PROBE_HANDOFF)
// Host counters bracket a complete batch. Use a fresh working directory on each run.
static void checkpoint(unsigned sequence) {
    auto prefix = "queue-" + std::to_string(sequence);
    auto marker = std::fopen((prefix + ".ready").c_str(), "wx");
    REQUIRE(marker && std::fclose(marker) == 0);
    auto deadline = Clock::now() + std::chrono::seconds(15);
    for (;;) {
        auto ack = std::fopen((prefix + ".ack").c_str(), "r");
        if (ack) {
            std::fclose(ack);
            return;
        }
        REQUIRE(Clock::now() < deadline);
        std::this_thread::sleep_for(std::chrono::milliseconds(3));
    }
}
#endif

#if (defined(PROBE_DX12) || defined(PROBE_METAL)) && defined(PROBE_TABLES)
#include "queue_phases.inc"
#elif defined(PROBE_PRESENT_FENCES)
#include "queue_present_fences.inc"
#elif defined(PROBE_HANDOFF)
#include "queue_handoff.inc"
#endif

int main(int argc, char **argv) {
    unsigned repeats = 60;
    if (argc == 2 || argc == 3) {
        char *end = nullptr;
        auto count = std::strtol(argv[1], &end, 10);
        REQUIRE(*end == 0 && count >= 1 && count <= 10000);
        repeats = unsigned(count);
    } else REQUIRE(argc == 1);
    // A Windows title started by the standalone guest has no console on the Mac.
    if (argc == 3) REQUIRE(std::freopen(argv[2], "wb", stdout) != nullptr);
    Backend backend;
#if (defined(PROBE_DX12) || defined(PROBE_METAL)) && defined(PROBE_TABLES)
    if (std::getenv("QUEUE_PROBE_PHASES") || std::getenv("QUEUE_PROBE_PROFILE_RECORD")) {
        if (std::getenv("QUEUE_PROBE_PROFILE_RECORD")) {
#ifdef PROBE_DX12
            REQUIRE(!std::getenv("QUEUE_PROBE_PHASES"));
            profile_recording(backend, repeats);
#else
            REQUIRE(!"Recording stack sampler requires DX12");
#endif
        } else {
            measure_phases(backend, repeats);
        }
        REQUIRE(std::fflush(stdout) == 0 && !std::ferror(stdout));
        return 0;
    }
#endif
#if defined(PROBE_HANDOFF)
    measure_handoff(backend, repeats);
#elif defined(PROBE_SHAPES)
    measure_shapes(backend, repeats);
#elif defined(PROBE_LOCK)
    measure_lock(backend, repeats);
#elif defined(PROBE_TABLES)
    std::puts("api,block,pass,scenario,trial,calls,rounds,lists,submits,waits,record_us,submit_us,wait_us,total_us");
    bool sample = std::getenv("QUEUE_PROBE_SAMPLE") != nullptr;
    std::vector<Result> results(repeats);
    unsigned seed = 0;
    for (auto period : {tiles, 4u, 1u}) {
        backend.period = period;
        for (unsigned i = 0; i < 5; ++i) run(backend, {1, 1, false}, ++seed);
    }
    const unsigned periods[] = {tiles, 4, 1, 1, 4, tiles, 4, 1, tiles};
    unsigned block = 0;
    for (auto period : periods) {
        backend.period = period;
        if (sample) checkpoint(2 * block);
        for (auto& r : results) r = run(backend, {1, 1, false}, ++seed);
        if (sample) checkpoint(2 * block + 1);
        for (const auto& r : results)
            std::printf("%s,%u,%u,table-%u,%u,%u,1,1,1,1,%.3f,%.3f,%.3f,%.3f\n",
                        backend.name, block, block / 3, tiles / period, r.seed, tiles,
                        r.record, r.submit, r.wait, r.total);
        ++block;
    }
#else
    std::vector<Case> cases;
    for (unsigned rounds : {1u, 256u}) {
        cases.push_back({1, rounds, false});
        for (unsigned groups : {4u, 32u}) {
            cases.push_back({groups, rounds, false});
            cases.push_back({groups, rounds, true});
        }
    }
    std::vector<Result> results;
#ifdef PROBE_BLOCKS
    REQUIRE(repeats == 100);
    unsigned seed = 0, sequence = 0;
    results.reserve(24000);
    for (auto c : cases)
        for (unsigned i = 0; i < 5; ++i) run(backend, c, ++seed);
    for (auto c : cases) {
        if (c.rounds != 1 || c.groups == 4) continue;
        unsigned trials = c.serial ? 500 : c.groups == 1 ? 12000 : 4000;
        checkpoint(sequence++);
        for (unsigned i = 0; i < trials; ++i) results.push_back(run(backend, c, ++seed));
        checkpoint(sequence++);
    }
#else
    results.reserve(repeats * cases.size());
    unsigned seed = 0;
    for (unsigned i = 0; i < repeats + 5; i++) {
        for (auto c : cases) {
            auto row = run(backend, c, ++seed);
            if (i >= 5) results.push_back(row);
        }
        std::rotate(cases.begin(), cases.begin() + 1, cases.end());
    }
#endif
    std::puts("api,trial,tiles,lanes,rounds,submit_calls,wait_calls,process_cpu_us,total_us,record_us,submit_us,wait_us,device_span_us");
    for (auto r : results)
        std::printf("%s,%u,%u,%u,%u,%u,%u,%.3f,%.3f,%.3f,%.3f,%.3f,%.3f\n", backend.name,
            r.seed, tiles, lanes, r.test.rounds, r.test.groups, r.test.serial ? r.test.groups : 1,
            r.cpu, r.total, r.record, r.submit, r.wait, r.device);
#endif
    REQUIRE(std::fflush(stdout) == 0 && !std::ferror(stdout));
}
