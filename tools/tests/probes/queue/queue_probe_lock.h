// SPDX-License-Identifier: MIT
// Vulkan requires external synchronization of VkQueue. Time only this mutex.
#include <condition_variable>
#include <mutex>
#include <thread>

static void measure_lock(Backend& backend, unsigned repeats) {
    struct Stats {
        double acquire = 0, hold = 0, longest = 0;
        unsigned missed = 0;
    };
    std::puts("trial,producers,calls,process_cpu_us,wall_us,acquire_sum_us,hold_sum_us,max_acquire_us,try_lock_misses,drain_us");
    for (unsigned trial = 1; trial <= 2 * (repeats + 5); ++trial) {
        unsigned producers = 1 + (trial % 2);
        backend.reset();
        for (unsigned i = 0; i < tiles; ++i) backend.record(i, i, 1, trial, 1, i + 1 == tiles);

        std::mutex gate, queueLock;
        std::condition_variable cv;
        unsigned ready = 0, finished = 0, next = 0;
        bool go = false;
        Stats stats[2]{};
        std::thread workers[2];
        for (unsigned p = 0; p < producers; p++) {
            workers[p] = std::thread([&, p] {
                {
                    std::unique_lock<std::mutex> lock(gate);
                    ++ready;
                    cv.notify_all();
                    cv.wait(lock, [&] { return go; });
                }
                Stats s;
                for (unsigned i = 0; i < tiles / producers; ++i) {
                    auto begin = Clock::now();
                    if (!queueLock.try_lock()) {
                        ++s.missed;
                        queueLock.lock();
                    }
                    auto acquired = Clock::now();
                    unsigned j = next++;
                    backend.submit(j, j + 1 == tiles);
                    auto end = Clock::now();
                    queueLock.unlock();
                    s.acquire += micros(begin, acquired);
                    s.longest = std::max(s.longest, micros(begin, acquired));
                    s.hold += micros(acquired, end);
                }
                stats[p] = s;
                std::lock_guard<std::mutex> lock(gate);
                ++finished;
                cv.notify_all();
            });
        }
        std::unique_lock<std::mutex> lock(gate);
        cv.wait(lock, [&] { return ready == producers; });
        auto cpu = process_cpu_us();
        auto start = Clock::now();
        go = true;
        cv.notify_all();
        cv.wait(lock, [&] { return finished == producers; });
        lock.unlock();
        auto submitted = Clock::now();
        backend.wait();
        auto end = Clock::now();
        double used = process_cpu_us() - cpu;
        for (unsigned p = 0; p < producers; ++p) workers[p].join();
        validate(backend, trial, 1);
        if (trial <= 10) continue;
        const auto& a = stats[0];
        const auto& b = stats[1];
        std::printf("%u,%u,%u,%.3f,%.3f,%.3f,%.3f,%.3f,%u,%.3f\n", trial, producers, tiles,
                    used, micros(start, end), a.acquire + b.acquire, a.hold + b.hold,
                    std::max(a.longest, b.longest), a.missed + b.missed, micros(submitted, end));
    }
}
