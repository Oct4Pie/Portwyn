// SPDX-License-Identifier: MIT
// Model the WSI binary semaphore handoff and fence fan-out without a swapchain.
// In "extra" move the fence to an empty tail. In "pair" also fence the wait.
static void measure_handoff(Backend& b, unsigned repeats) {
    struct Case { const char *name; bool work, tail, pair; };
    constexpr Case cases[] = {
        {"empty-single", false, false, false},
        {"empty-extra", false, true, false},
        {"empty-pair", false, true, true},
        {"work-single", true, false, false},
        {"work-extra", true, true, false},
        {"work-pair", true, true, true},
    };
    constexpr unsigned n = sizeof(cases) / sizeof(cases[0]);
    const bool sample = std::getenv("QUEUE_PROBE_SAMPLE") != nullptr;
    VkSemaphoreCreateInfo sc{VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    VkSemaphore ready{};
    VK_OK(vkCreateSemaphore(b.dev, &sc, nullptr, &ready));
    VkFenceCreateInfo fc{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkFence fences[] = {b.fence, VK_NULL_HANDLE};
    VK_OK(vkCreateFence(b.dev, &fc, nullptr, &fences[1]));

    VkSubmitInfo producer{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    producer.commandBufferCount = 1;
    producer.signalSemaphoreCount = 1;
    producer.pSignalSemaphores = &ready;
    const VkPipelineStageFlags stage = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkSubmitInfo consumer{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    consumer.waitSemaphoreCount = 1;
    consumer.pWaitSemaphores = &ready;
    consumer.pWaitDstStageMask = &stage;
    const VkSubmitInfo tail{VK_STRUCTURE_TYPE_SUBMIT_INFO};

    struct Time { double submit, wait; };
    std::vector<Time> times(repeats);
    unsigned seq = 0;
    std::puts("api,block,pass,scenario,trial,calls,rounds,lists,submits,waits,record_us,submit_us,wait_us,total_us");
    for (unsigned block = 0; block < 3 * n; ++block) {
        const unsigned pass = block / n, k = block % n;
        auto c = cases[pass == 0 ? k : pass == 1 ? n - 1 - k : (k + n / 2) % n];
        const unsigned count = c.pair ? 2 : 1;
        const VkFence onWait = c.pair ? fences[1] : c.tail ? VK_NULL_HANDLE : fences[0];
        // Alternate seeds to catch stale results. Use the same pair for all three cases.
        const unsigned seed = pass * 2 + 1;
        b.reset();
        for (unsigned i = 0; i < 2; ++i) {
            if (c.work) {
                b.record(i, 0, tiles, seed + i, 1, true);
            } else {
                VkCommandBufferBeginInfo info{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
                VK_OK(vkBeginCommandBuffer(b.cmd[i], &info));
                VK_OK(vkEndCommandBuffer(b.cmd[i]));
            }
        }
        for (unsigned trial = 0; trial < repeats + 6; ++trial) {
            if (sample && trial == 6) checkpoint(2 * block);
            producer.pCommandBuffers = &b.cmd[trial % 2];
            auto start = Clock::now();
            VK_OK(vkQueueSubmit(b.queue, 1, &producer, VK_NULL_HANDLE));
            VK_OK(vkQueueSubmit(b.queue, 1, &consumer, onWait));
            if (c.tail) VK_OK(vkQueueSubmit(b.queue, 1, &tail, fences[0]));
            auto sent = Clock::now();
            VK_OK(vkWaitForFences(b.dev, count, fences, VK_TRUE, 10000000000ull));
            auto done = Clock::now();
            if (trial >= 6) times[trial - 6] = {micros(start, sent), micros(sent, done)};
            if (c.work) validate(b, seed + trial % 2, 1);
            VK_OK(vkResetFences(b.dev, count, fences));
        }
        if (sample) checkpoint(2 * block + 1);
        for (auto t : times)
            std::printf("%s,%u,%u,%s,%u,%u,%u,1,%u,1,0,%.3f,%.3f,%.3f\n",
                        b.name, block, pass, c.name, ++seq, c.work ? tiles : 0u,
                        unsigned(c.work), c.tail ? 3u : 2u, t.submit, t.wait, t.submit + t.wait);
    }
    vkDestroyFence(b.dev, fences[1], nullptr);
    vkDestroySemaphore(b.dev, ready, nullptr);
}
