// SPDX-License-Identifier: MIT
// Alternate two recordings. The last fence protects reuse and the host read.
struct Handoff {
    const char *name;
    unsigned lists;
    bool compute, split, drain;
    bool fence = false; // Vulkan binary fence instead of timeline semaphore
    bool signalEach = false;
};

static void measure_handoff(Backend& b, unsigned repeats) {
    constexpr Handoff cases[] = {
        {"host", 0, false, false, false},
        {"signal", 0, false, false, false},
        {"empty", 1, false, false, false},
        {"empty-batch", 8, false, false, false},
        {"empty-split", 8, false, true, false},
        {"empty-drain", 8, false, true, true},
        {"work", 1, true, false, false},
        {"work-batch", 8, true, false, false},
        {"work-split", 8, true, true, false},
        {"work-drain", 8, true, true, true},
#ifdef PROBE_VK
        {"empty-signals", 8, false, true, false, false, true},
        {"work-signals", 8, true, true, false, false, true},
        {"empty-fence", 1, false, false, false, true},
        {"work-fence", 1, true, false, false, true},
#endif
    };
    constexpr unsigned n = sizeof(cases) / sizeof(cases[0]);
    const bool sample = std::getenv("QUEUE_PROBE_SAMPLE") != nullptr;
#ifdef PROBE_VK
    VkSemaphoreTypeCreateInfo type{VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO};
    type.semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE;
    VkSemaphoreCreateInfo create{VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    create.pNext = &type;
    VkSemaphore timeline{};
    VK_OK(vkCreateSemaphore(b.dev, &create, nullptr, &timeline));
    uint64_t value = 0;
#endif
    struct Time { double submit, wait; };
    std::vector<Time> times(repeats);
    unsigned seq = 0;
    std::puts("api,block,pass,scenario,trial,calls,rounds,lists,submits,waits,record_us,submit_us,wait_us,total_us");
    for (unsigned block = 0; block < n * 3; ++block) {
        unsigned pass = block / n, k = block % n;
        auto c = cases[pass == 0 ? k : pass == 1 ? n - 1 - k : (k + n / 2) % n];
        bool local = !std::strcmp(c.name, "host");
        unsigned steps = c.split ? c.lists : 1;
        unsigned batch = c.lists / steps;
        unsigned seed = 2 * block + 1;
        b.reset();
        for (unsigned i = 0; i < 2 * c.lists; ++i) {
            if (c.compute) {
                unsigned count = tiles / c.lists, j = i % c.lists;
                b.record(i, j * count, count, seed + i / c.lists, 1, j + 1 == c.lists);
            } else {
#ifdef PROBE_VK
                VkCommandBufferBeginInfo info{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
                VK_OK(vkBeginCommandBuffer(b.cmd[i], &info));
                VK_OK(vkEndCommandBuffer(b.cmd[i]));
#else
                DX_OK(b.lists[i]->Reset(b.allocator.Get(), nullptr));
                DX_OK(b.lists[i]->Close());
#endif
            }
        }
        for (unsigned trial = 0; trial < repeats + 6; ++trial) {
            if (sample && trial == 6) checkpoint(2 * block);
            auto start = Clock::now();
            double waited = 0;
            for (unsigned step = 0; step < steps; ++step) {
                unsigned first = (trial % 2) * c.lists + step * batch;
                bool drain = c.drain || step + 1 == steps;
#ifdef PROBE_VK
                if (c.fence || (!drain && !c.signalEach)) {
                    b.submit(first, drain, batch);
                } else if (local) {
                    VkSemaphoreSignalInfo signal{VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO};
                    signal.semaphore = timeline;
                    signal.value = ++value;
                    VK_OK(vkSignalSemaphore(b.dev, &signal));
                } else {
                    ++value;
                    VkTimelineSemaphoreSubmitInfo t{VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO};
                    t.signalSemaphoreValueCount = 1;
                    t.pSignalSemaphoreValues = &value;
                    VkSubmitInfo s{VK_STRUCTURE_TYPE_SUBMIT_INFO};
                    s.pNext = &t;
                    s.commandBufferCount = batch;
                    s.pCommandBuffers = &b.cmd[first];
                    s.signalSemaphoreCount = 1;
                    s.pSignalSemaphores = &timeline;
                    VK_OK(vkQueueSubmit(b.queue, 1, &s, VK_NULL_HANDLE));
                }
#else
                if (batch) b.submit(first, drain, batch);
                else if (local) DX_OK(b.fence->Signal(++b.value));
                else DX_OK(b.queue->Signal(b.fence.Get(), ++b.value));
#endif
                if (!drain) continue;
                auto submitted = Clock::now();
#ifdef PROBE_VK
                if (!c.fence) {
                    VkSemaphoreWaitInfo wait{VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO};
                    wait.semaphoreCount = 1;
                    wait.pSemaphores = &timeline;
                    wait.pValues = &value;
                    VK_OK(vkWaitSemaphores(b.dev, &wait, 10000000000ull));
                } else
#endif
                    b.wait();
                waited += micros(submitted, Clock::now());
            }
            auto total = micros(start, Clock::now());
            if (trial >= 6) times[trial - 6] = {total - waited, waited};
            if (c.compute) validate(b, seed + trial % 2, 1);
        }
        if (sample) checkpoint(2 * block + 1);
        for (auto t : times)
            std::printf("%s,%u,%u,%s,%u,%u,%u,%u,%u,%u,0,%.3f,%.3f,%.3f\n",
                        b.name, block, pass, c.name, ++seq, c.compute ? tiles : 0u,
                        unsigned(c.compute), c.lists, local ? 0u : steps, c.drain ? steps : 1u,
                        t.submit, t.wait, t.submit + t.wait);
    }
#ifdef PROBE_VK
    vkDestroySemaphore(b.dev, timeline, nullptr);
#endif
}
