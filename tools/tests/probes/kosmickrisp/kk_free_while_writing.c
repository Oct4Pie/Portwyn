/* SPDX-License-Identifier: MIT */
/* Allocate, let the GPU fill, free while it does: the device must survive and
 * memory must come back. Usage: ROUNDS MIB WAIT_EVERY [empty], e.g. 10000 4 16 */
#include <vulkan/vulkan.h>
#include <mach/mach.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#define CHECK(x) do { VkResult r_ = (x); if (r_) { fprintf(stderr, "%s = %d in round %d\n", #x, r_, round_); exit(2); } } while (0)
static int round_ = -1;
static double foot(void) { task_vm_info_data_t i; mach_msg_type_number_t n = TASK_VM_INFO_COUNT; task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&i, &n); return i.phys_footprint / 1048576.0; }
static double now(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }
int main(int c, char **v) {
    if (c < 4 || atoi(v[1]) < 1 || atoi(v[2]) < 1 || atoi(v[3]) < 1) {
        fprintf(stderr, "usage: %s ROUNDS MIB WAIT_EVERY [empty], all from 1\n", v[0]); return 2; }
    int n = atoi(v[1]), every = atoi(v[3]); VkDeviceSize size = (VkDeviceSize)atoi(v[2]) << 20; int empty = c > 4;
    VkInstance in; const char *ie[] = {"VK_KHR_portability_enumeration"};
    CHECK(vkCreateInstance(&(VkInstanceCreateInfo){.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .flags = 1, .enabledExtensionCount = 1, .ppEnabledExtensionNames = ie,
        .pApplicationInfo = &(VkApplicationInfo){.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3}}, 0, &in));
    uint32_t k = 1; VkPhysicalDevice p; vkEnumeratePhysicalDevices(in, &k, &p); float q = 1; VkDevice d;
    CHECK(vkCreateDevice(p, &(VkDeviceCreateInfo){.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1, .pQueuePriorities = &q}}, 0, &d));
    VkQueue qu; vkGetDeviceQueue(d, 0, 0, &qu);
    enum { SLOTS = 64 }; VkCommandPool pool[SLOTS]; VkCommandBuffer cb[SLOTS]; VkFence f[SLOTS];
    for (int i = 0; i < SLOTS; i++) {
        CHECK(vkCreateCommandPool(d, &(VkCommandPoolCreateInfo){.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO}, 0, &pool[i]));
        CHECK(vkAllocateCommandBuffers(d, &(VkCommandBufferAllocateInfo){.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool[i], .commandBufferCount = 1}, &cb[i]));
        CHECK(vkCreateFence(d, &(VkFenceCreateInfo){.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = 1}, 0, &f[i]));
    }
    double start = 0, peak = 0, worst_free = 0, worst_alloc = 0, t0 = now();
    for (round_ = 0; round_ < n; round_++) {
        if (round_ == 100) { vkDeviceWaitIdle(d); start = foot(); }
        VkBuffer b; VkDeviceMemory m; int s = round_ % SLOTS;
        CHECK(vkWaitForFences(d, 1, &f[s], 1, ~0ull)); CHECK(vkResetFences(d, 1, &f[s])); CHECK(vkResetCommandPool(d, pool[s], 0));
        CHECK(vkCreateBuffer(d, &(VkBufferCreateInfo){.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT}, 0, &b));
        double t = now(); CHECK(vkAllocateMemory(d, &(VkMemoryAllocateInfo){.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = size + 65536, .memoryTypeIndex = 0}, 0, &m)); t = now() - t; if (t > worst_alloc) worst_alloc = t;
        CHECK(vkBindBufferMemory(d, b, m, 0));
        CHECK(vkBeginCommandBuffer(cb[s], &(VkCommandBufferBeginInfo){.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = 1}));
        if (!empty) vkCmdFillBuffer(cb[s], b, 0, size, round_);
        CHECK(vkEndCommandBuffer(cb[s]));
        CHECK(vkQueueSubmit(qu, 1, &(VkSubmitInfo){.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb[s]}, f[s]));
        t = now(); vkDestroyBuffer(d, b, 0); vkFreeMemory(d, m, 0); t = now() - t; if (t > worst_free) worst_free = t;
        if (round_ % every == 0) { CHECK(vkWaitForFences(d, 1, &f[s], 1, ~0ull)); double x = foot(); if (x > peak) peak = x; }
    }
    vkDeviceWaitIdle(d); double ms = now() - t0; double end = foot(); 
    for (int i = 0; i < SLOTS; i++) { vkDestroyFence(d, f[i], 0); vkDestroyCommandPool(d, pool[i], 0); }
    vkDestroyDevice(d, 0);
    printf("start %.0f peak %.0f end %.0f after device %.0f MiB; worst alloc %.2f free %.2f ms; %.1f us a round\n", start, peak, end, foot(), worst_alloc, worst_free, ms * 1e3 / n);
    int ok = end < start + 64; puts(ok ? "PASS" : "FAIL memory kept");
    vkDestroyInstance(in, 0); return !ok;
}
