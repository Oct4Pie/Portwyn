/* Waits for a query behind several seconds of GPU work, then for one that was
 * never submitted. kk_query_wait COMP.spv; exits 0 when both waits end right. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <time.h>
#include <vulkan/vulkan.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(255);                                                                             \
        }                                                                                          \
    } while (0)
#define SLICES 80

static double now(void) { return clock_gettime_nsec_np(CLOCK_MONOTONIC) * 1e-9; }

static double cpu(void) {
    struct rusage u;
    getrusage(RUSAGE_SELF, &u);
    return u.ru_utime.tv_sec + u.ru_stime.tv_sec + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) * 1e-6;
}

static VkDevice device;
static VkQueue queue;
static VkCommandPool pool;
static VkPipeline pipeline;
static VkPipelineLayout layout;
static VkDescriptorSet set;
static VkQueryPool queries;

static void submit(uint32_t rounds, uint32_t query) {
    VkCommandBufferAllocateInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool,
                                        VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer command;
    CHECK(vkAllocateCommandBuffers(device, &info, &command));
    VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &begin));
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
    vkCmdPushConstants(command, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 4, &rounds);
    vkCmdDispatch(command, 4096, 1, 1);
    VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_SHADER_WRITE_BIT,
                               VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &barrier, 0, 0, 0, 0);
    if (query != UINT32_MAX)
        vkCmdWriteTimestamp(command, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, queries, query);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo work = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                         .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &work, 0));
}

static VkResult wait_for(uint32_t query, double *seconds, double *busy) {
    uint64_t value;
    double wall = now(), used = cpu();
    VkResult r = vkGetQueryPoolResults(device, queries, query, 1, sizeof(value), &value,
                                       sizeof(value),
                                       VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT);
    *seconds = now() - wall;
    *busy = cpu() - used;
    return r;
}

int main(int argc, char **argv) {
    if (argc != 2) return 255;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    VkPhysicalDevice physical;
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            .hostQueryReset = VK_TRUE};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f12,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkQueryPoolCreateInfo query_info = {VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                                        .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 3};
    CHECK(vkCreateQueryPool(device, &query_info, 0, &queries));
    vkResetQueryPool(device, queries, 0, 3);

    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 4096,
                                      .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    uint32_t type = 0;
    while (!(r.memoryTypeBits >> type & 1)) type++;
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size, type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    VkDescriptorSetLayoutBinding binding = {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1,
                                            VK_SHADER_STAGE_COMPUTE_BIT};
    VkDescriptorSetLayoutCreateInfo set_info = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1,
        .pBindings = &binding};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, 0, &set_layout));
    VkPushConstantRange push = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 4};
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0, 0,
                                              1, &set_layout, 1, &push};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1};
    VkDescriptorPoolCreateInfo sets_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                                            .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &size};
    VkDescriptorPool sets;
    CHECK(vkCreateDescriptorPool(device, &sets_info, 0, &sets));
    VkDescriptorSetAllocateInfo set_allocate = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                                sets, 1, &set_layout};
    CHECK(vkAllocateDescriptorSets(device, &set_allocate, &set));
    VkDescriptorBufferInfo range = {buffer, 0, VK_WHOLE_SIZE};
    VkWriteDescriptorSet write = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
                                  .descriptorCount = 1,
                                  .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                                  .pBufferInfo = &range};
    vkUpdateDescriptorSets(device, 1, &write, 0, 0);
    static uint32_t code[4096];
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 255;
    size_t bytes = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo module_info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0,
                                            bytes, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, 0, &module));
    VkComputePipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                  VK_SHADER_STAGE_COMPUTE_BIT, module, "main"},
        .layout = layout};
    CHECK(vkCreateComputePipelines(device, 0, 1, &pipeline_info, 0, &pipeline));

    /* Slices of about 60 ms: far below the GPU watchdog, 4 s together. */
    uint32_t rounds = 1000;
    double slice = 0;
    submit(rounds, UINT32_MAX);
    CHECK(vkQueueWaitIdle(queue));
    while (slice < 0.03) {
        rounds *= 2;
        slice = 1;
        for (int i = 0; i < 3; i++) {
            double start = now();
            submit(rounds, UINT32_MAX);
            CHECK(vkQueueWaitIdle(queue));
            if (now() - start < slice) slice = now() - start;
        }
    }
    rounds *= 0.06 / slice;
    double seconds, busy;
    for (int i = 0; i < SLICES; i++) submit(rounds, i == SLICES - 1 ? 0 : UINT32_MAX);
    VkResult slow = wait_for(0, &seconds, &busy);
    printf("slow GPU: result %d after %.1f s, CPU %.2f s\n", slow, seconds, busy);
    int ok = slow == VK_SUCCESS && seconds > 2.2 && busy < seconds * 0.2;
    CHECK(vkQueueWaitIdle(queue));
    submit(100, 1);
    VkResult quick = wait_for(1, &seconds, &busy);
    printf("short work: result %d after %.2f ms\n", quick, seconds * 1e3);
    ok &= quick == VK_SUCCESS && seconds < 0.5;
    VkResult never = wait_for(2, &seconds, &busy);
    printf("never submitted: result %d after %.1f s, CPU %.2f s\n", never, seconds, busy);
    ok &= never == VK_ERROR_DEVICE_LOST && seconds > 1.5 && seconds < 5 && busy < seconds * 0.2;
    return !ok;
}
