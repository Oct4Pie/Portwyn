/* Timestamps written, copied and reset in random order over the command buffers
 * of a submit. Every copy must see the last write before it. Prints "wrong=N".
 * kk_timestamps ROUNDS SEED */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(255);                                                                             \
        }                                                                                          \
    } while (0)
#define QUERIES 48
#define BUFFERS 12
#define COPIES 1024

static VkDevice device;
static VkQueue queue;
static VkQueryPool queries;
static VkBuffer buffer;
static uint64_t *results;
static int wrong;

/* What the queries hold after the commands recorded so far: the number of the
 * write, 0 after a reset. */
static uint32_t held[QUERIES], resets[QUERIES], writes;
static struct {
    uint32_t write, offset;
} copies[COPIES * 2];
static uint32_t copy_count;

/* rand() is also called by others in the process. */
static uint64_t state;
static uint32_t rnd(uint32_t n) {
    state = state * 6364136223846793005ull + 1442695040888963407ull;
    return (uint32_t)(state >> 33) % n;
}

static void order(VkCommandBuffer c) {
    VkMemoryBarrier b = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                         VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         0, 1, &b, 0, 0, 0, 0);
}

static void copy(VkCommandBuffer c, uint32_t first, uint32_t count) {
    if (copy_count + count > COPIES) return;
    order(c);
    vkCmdCopyQueryPoolResults(c, queries, first, count, buffer, copy_count * 16, 16,
                              VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT);
    order(c);
    for (uint32_t i = 0; i < count; i++) {
        copies[copy_count].write = held[first + i];
        copies[copy_count].offset = copy_count;
        copy_count++;
    }
}

static void reset(VkCommandBuffer c, uint32_t first, uint32_t count) {
    order(c);
    vkCmdResetQueryPool(c, queries, first, count);
    order(c);
    for (uint32_t i = 0; i < count; i++) held[first + i] = 0, resets[first + i]++;
}

static void write_time(VkCommandBuffer c, uint32_t query, int in_pass) {
    if (held[query]) reset(c, query, 1);
    VkRenderingInfo info = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, {64, 64}},
                            .layerCount = 1};
    if (in_pass) vkCmdBeginRendering(c, &info);
    vkCmdWriteTimestamp(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, queries, query);
    if (in_pass) vkCmdEndRendering(c);
    order(c);
    held[query] = ++writes;
}

static void record(VkCommandBuffer c, int amount) {
    for (int i = rnd(amount); i >= 0; i--) {
        uint32_t first = rnd(QUERIES), count = 1 + rnd(QUERIES - first);
        switch (rnd(8)) {
        case 0: reset(c, first, count); break;
        case 1: copy(c, first, count); break;
        case 2: copy(c, first, 1); break;
        case 3: write_time(c, first, 1); break;
        default: write_time(c, first, 0);
        }
    }
}

static int by_write(const void *a, const void *b) {
    const uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return x < y ? -1 : x > y;
}

/* The later a write, the later its time. */
static void check(uint32_t round) {
    qsort(copies, copy_count, sizeof(copies[0]), by_write);
    uint64_t last = 0, value = 0;
    uint32_t write = 0;
    for (uint32_t i = 0; i < copy_count; i++) {
        const uint64_t time = results[copies[i].offset * 2], there = results[copies[i].offset * 2 + 1];
        int bad = there != (copies[i].write != 0);
        if (copies[i].write) {
            if (copies[i].write == write) {
                bad |= time != value;
            } else {
                last = value;
                value = time;
                write = copies[i].write;
                bad |= time < last || time == 0;
            }
        }
        if (bad && wrong++ < 10)
            printf("round %u write %u: available %llu time %llu, before %llu\n", round,
                   copies[i].write, (unsigned long long)there, (unsigned long long)time,
                   (unsigned long long)last);
    }
}

int main(int argc, char **argv) {
    const uint32_t rounds = argc > 1 ? atoi(argv[1]) : 200;
    state = argc > 2 ? atoi(argv[2]) : 1;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&ii, 0, &instance));
    VkPhysicalDevice physical;
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1, &priority};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &f13, .hostQueryReset = VK_TRUE};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f12, .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &qi};
    CHECK(vkCreateDevice(physical, &di, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
                                  VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pi, 0, &pool));
    VkQueryPoolCreateInfo qpi = {VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                                 .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = QUERIES};
    CHECK(vkCreateQueryPool(device, &qpi, 0, &queries));
    vkResetQueryPool(device, queries, 0, QUERIES);
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = COPIES * 16,
                             .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    CHECK(vkCreateBuffer(device, &bi, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(physical, &mp);
    uint32_t type = 0;
    while (!(r.memoryTypeBits >> type & 1) ||
           !(mp.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT))
        type++;
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size, type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &ai, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&results));

    VkCommandBuffer c[BUFFERS], secondary[BUFFERS], twice;
    VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool,
                                      VK_COMMAND_BUFFER_LEVEL_PRIMARY, BUFFERS};
    CHECK(vkAllocateCommandBuffers(device, &ca, c));
    ca.commandBufferCount = 1;
    CHECK(vkAllocateCommandBuffers(device, &ca, &twice));
    ca.level = VK_COMMAND_BUFFER_LEVEL_SECONDARY;
    ca.commandBufferCount = BUFFERS;
    CHECK(vkAllocateCommandBuffers(device, &ca, secondary));

    /* Submitted over and over, twice in a submit: sets query 0. */
    VkCommandBufferBeginInfo again = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, 0,
                                      VK_COMMAND_BUFFER_USAGE_SIMULTANEOUS_USE_BIT};
    CHECK(vkBeginCommandBuffer(twice, &again));
    held[0] = 1;
    write_time(twice, 0, 0);
    CHECK(vkEndCommandBuffer(twice));
    held[0] = 0;

    uint64_t total = 0;
    for (uint32_t round = 0; round < rounds; round++) {
        VkCommandBuffer order_[BUFFERS * 2];
        uint32_t count = 0, buffers = 1 + rnd(BUFFERS);
        VkSubmitInfo submits[2] = {{VK_STRUCTURE_TYPE_SUBMIT_INFO}, {VK_STRUCTURE_TYPE_SUBMIT_INFO}};
        copy_count = 0;
        memset(resets, 0, sizeof(resets));
        if (rnd(2)) {
            vkResetQueryPool(device, queries, 0, QUERIES);
            memset(held, 0, sizeof(held));
        } else {
            for (uint32_t q = 0; q < QUERIES; q++) resets[q] = held[q] != 0;
        }
        for (uint32_t i = 0; i < buffers; i++) {
            VkCommandBufferInheritanceInfo inherit = {
                VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO};
            VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                                              .pInheritanceInfo = &inherit};
            CHECK(vkBeginCommandBuffer(c[i], &begin));
            record(c[i], rnd(3) ? 3 : 40);
            if (!rnd(3)) {
                CHECK(vkBeginCommandBuffer(secondary[i], &begin));
                record(secondary[i], 4);
                CHECK(vkEndCommandBuffer(secondary[i]));
                vkCmdExecuteCommands(c[i], 1, &secondary[i]);
                record(c[i], 2);
            }
            if (i == buffers - 1 && rnd(2)) copy(c[i], 0, QUERIES);
            CHECK(vkEndCommandBuffer(c[i]));
            order_[count++] = c[i];
            if (!rnd(4)) {
                order_[count++] = twice;
                held[0] = ++writes;
                resets[0]++;
            }
        }
        submits[0].pCommandBuffers = order_;
        submits[0].commandBufferCount = rnd(count + 1);
        submits[1].pCommandBuffers = order_ + submits[0].commandBufferCount;
        submits[1].commandBufferCount = count - submits[0].commandBufferCount;
        CHECK(vkQueueSubmit(queue, 2, submits, 0));
        const int idle = rnd(2);
        if (idle) CHECK(vkQueueWaitIdle(queue));
        /* The same through the host. Without the idle queue an older result can
         * still be there, so only what was written once. */
        for (uint32_t q = 0; q < QUERIES && copy_count < COPIES; q++) {
            uint64_t *out = results + copy_count * 2, value[2] = {0, 0};
            if (held[q] && (idle || !resets[q]))
                CHECK(vkGetQueryPoolResults(device, queries, q, 1, 16, value, 16,
                                            VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT |
                                                VK_QUERY_RESULT_WITH_AVAILABILITY_BIT));
            else
                continue;
            out[0] = value[0];
            out[1] = value[1];
            copies[copy_count].write = held[q];
            copies[copy_count].offset = copy_count;
            copy_count++;
        }
        CHECK(vkQueueWaitIdle(queue));
        total += copy_count;
        check(round);
    }
    vkDestroyQueryPool(device, queries, 0);
    vkDestroyCommandPool(device, pool, 0);
    vkDestroyDevice(device, 0);
    printf("results=%llu writes=%u wrong=%d\n", (unsigned long long)total, writes, wrong);
    return wrong != 0;
}
