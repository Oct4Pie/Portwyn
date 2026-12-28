// Creating and destroying a buffer must cost the same however many others are alive.
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <vulkan/vulkan.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { fprintf(stderr, "FAIL: %s: %d\n", #call, r); exit(1); } } while (0)
enum { FEW = 100, MANY = 50000, ROUNDS = 2000 };

static VkDevice device;
static VkBufferUsageFlags usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;

static VkDeviceMemory allocate(VkDeviceSize size, const void *next) {
    VkMemoryAllocateFlagsInfo flags = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, next, VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, 0};
    VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &flags, size, 0};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &info, NULL, &memory));
    return memory;
}

static VkBuffer create(void) {
    VkBufferCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 256, .usage = usage};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, NULL, &buffer));
    return buffer;
}

static double churn(VkDeviceMemory memory, VkDeviceSize offset) {
    double best = 1e30;
    for (int run = 0; run < 7; run++) {
        uint64_t start = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID);
        for (int i = 0; i < ROUNDS; i++) {
            VkBuffer buffer = create();
            CHECK(vkBindBufferMemory(device, buffer, memory, offset));
            vkDestroyBuffer(device, buffer, NULL);
        }
        double cost = (double)(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - start) / ROUNDS;
        if (cost < best) best = cost;
    }
    return best;
}

int main(void) {
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_2};
    VkInstanceCreateInfo instance_info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t count = 1;
    VkPhysicalDevice gpu;
    CHECK(vkEnumeratePhysicalDevices(instance, &count, &gpu));
    VkPhysicalDeviceVulkan12Features features = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .bufferDeviceAddress = VK_TRUE};
    float priority = 1;
    VkDeviceQueueCreateInfo queue = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1, .pQueuePriorities = &priority};
    VkDeviceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &features, .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue};
    CHECK(vkCreateDevice(gpu, &info, NULL, &device));

    int failed = 0;
    VkBuffer *live = calloc(MANY, sizeof *live);
    for (int address = 0; address < 2; address++) {
        if (address) usage |= VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT;
        VkDeviceMemory memory = allocate((VkDeviceSize)(MANY + 1) * 256, NULL);
        double cost[2];
        for (int step = 0; step < 2; step++) {
            for (int i = step ? FEW : 0; i < (step ? MANY : FEW); i++) {
                live[i] = create();
                CHECK(vkBindBufferMemory(device, live[i], memory, (VkDeviceSize)i * 256));
            }
            cost[step] = churn(memory, (VkDeviceSize)MANY * 256);
        }
        // Two lists of the device or the memory took 200 times as long and more.
        int slow = cost[1] > 5 * cost[0];
        printf("%s: %s buffers, %.0f ns with %d alive, %.0f ns with %d\n", slow ? "FAIL" : "PASS",
               address ? "addressable" : "plain", cost[0], FEW, cost[1], MANY);
        failed |= slow;
        // Half of them go before their memory and half after it, out of order.
        for (int i = 0; i < MANY; i += 2) vkDestroyBuffer(device, live[(i * 7ll) % MANY], NULL), live[(i * 7ll) % MANY] = VK_NULL_HANDLE;
        vkFreeMemory(device, memory, NULL);
        for (int i = MANY - 1; i >= 0; i--) if (live[i]) vkDestroyBuffer(device, live[i], NULL);
    }

    // A dedicated buffer, and one that is never bound.
    VkBuffer dedicated = create(), unbound = create();
    VkMemoryDedicatedAllocateInfo to = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, NULL, VK_NULL_HANDLE, dedicated};
    VkDeviceMemory memory = allocate(256, &to);
    CHECK(vkBindBufferMemory(device, dedicated, memory, 0));
    vkDestroyBuffer(device, unbound, NULL);
    vkDestroyBuffer(device, dedicated, NULL);
    vkFreeMemory(device, memory, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    free(live);
    return failed;
}
