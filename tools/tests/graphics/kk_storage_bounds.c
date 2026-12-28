/* Storage buffer reads near and far past the end of their descriptor: words
 * inside are right, words outside are zero, for null descriptors too.
 * Prints "wrong=N". kk_storage_bounds SHADER */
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
#define READS 1024
#define WORDS 4096
#define OFFSET 256

static VkPhysicalDevice physical;
static VkDevice device;

static VkBuffer make_buffer(VkDeviceSize size, void *map) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
                               .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, 0, &buffer));
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(device, buffer, &need);
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    uint32_t type = 0;
    while (!(need.memoryTypeBits >> type & 1) ||
           !(p.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT))
        type++;
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, map));
    return buffer;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&ii, 0, &instance));
    uint32_t one = 1;
    vkEnumeratePhysicalDevices(instance, &one, &physical);
    VkPhysicalDeviceRobustness2FeaturesEXT robust = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT, 0, VK_TRUE, VK_FALSE, VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, &robust, .scalarBlockLayout = VK_TRUE};
    VkPhysicalDeviceFeatures f = {.robustBufferAccess = VK_TRUE, .shaderInt64 = VK_TRUE};
    float priority = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1,
                                  .pQueuePriorities = &priority};
    const char *extension = "VK_EXT_robustness2";
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f12, 0, 1, &qi, 0, 0, 1,
                             &extension, &f};
    CHECK(vkCreateDevice(physical, &di, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    uint32_t *data, *words, *out;
    VkBuffer buffers[3] = {make_buffer(WORDS * 4, &data), make_buffer(READS * 4, &words),
                           make_buffer(READS * 128, &out)};
    for (int i = 0; i < WORDS; i++) data[i] = 0xA0000000u + i;

    VkDescriptorSetLayoutBinding b[3];
    for (int i = 0; i < 3; i++)
        b[i] = (VkDescriptorSetLayoutBinding){i, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1,
                                              VK_SHADER_STAGE_COMPUTE_BIT};
    VkDescriptorSetLayoutCreateInfo li = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                                          .bindingCount = 3, .pBindings = b};
    VkDescriptorSetLayout layout;
    CHECK(vkCreateDescriptorSetLayout(device, &li, 0, &layout));
    VkPipelineLayoutCreateInfo pi = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                     .setLayoutCount = 1, .pSetLayouts = &layout};
    VkPipelineLayout pipeline_layout;
    CHECK(vkCreatePipelineLayout(device, &pi, 0, &pipeline_layout));
    static uint32_t code[16384];
    FILE *file = fopen(argv[1], "rb");
    if (!file) return 2;
    size_t size = fread(code, 1, sizeof(code), file);
    fclose(file);
    VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &mi, 0, &module));
    VkComputePipelineCreateInfo ci = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                  .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"},
        .layout = pipeline_layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, 0, 1, &ci, 0, &pipeline));
    VkDescriptorPoolSize ps = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 3};
    VkDescriptorPoolCreateInfo di2 = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1,
                                      .poolSizeCount = 1, .pPoolSizes = &ps};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &di2, 0, &pool));
    VkDescriptorSetAllocateInfo ai = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0, pool, 1,
                                      &layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &ai, &set));
    VkCommandPoolCreateInfo cpi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                   .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool commands;
    CHECK(vkCreateCommandPool(device, &cpi, 0, &commands));
    VkCommandBufferAllocateInfo cai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, commands,
                                       VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer cmd;
    CHECK(vkAllocateCommandBuffers(device, &cai, &cmd));

    /* Words in the descriptor; the buffer goes on behind it. 0 is null. */
    static const uint32_t ranges[] = {0, 1, 2, 3, 5, 10, 64, 67, 200, WORDS - OFFSET / 4};
    /* First output, words read, first word within the element, element size */
    static const uint8_t reads[][4] = {{0, 1, 0, 1},   {1, 2, 0, 2},   {3, 3, 0, 3},  {6, 4, 0, 4},
                                       {10, 2, 0, 2},  {12, 4, 0, 4},  {16, 4, 0, 10}, {20, 3, 4, 10},
                                       {23, 1, 7, 10}, {24, 2, 8, 10}};
    int wrong = 0, inside = 0, outside = 0;
    for (unsigned r = 0; r < sizeof(ranges) / sizeof(*ranges); r++) {
        const uint32_t range = ranges[r];
        for (uint32_t i = 0; i < READS; i++)
            words[i] = i < 600 ? i : i < 800 ? 0x40000000u - (800 - i) * 3 :
                       i < 1000 ? range + (1u << (i % 30)) + i / 30 : range - (i - 1000) / 2;
        for (uint32_t i = 0; i < READS; i++) words[i] &= 0x3fffffff;
        memset(out, 0x55, READS * 128);
        VkDescriptorBufferInfo info[3] = {{range ? buffers[0] : 0, range ? OFFSET : 0,
                                           range ? range * 4 : VK_WHOLE_SIZE},
                                          {buffers[1], 0, VK_WHOLE_SIZE},
                                          {buffers[2], 0, VK_WHOLE_SIZE}};
        VkWriteDescriptorSet w = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 0, 0, 1,
                                  VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 0, info};
        VkWriteDescriptorSet all[3] = {w, w, w};
        for (int i = 0; i < 3; i++) all[i].dstBinding = i, all[i].pBufferInfo = info + i;
        vkUpdateDescriptorSets(device, 3, all, 0, 0);
        VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(cmd, &bi));
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline_layout, 0, 1, &set,
                                0, 0);
        vkCmdDispatch(cmd, READS / 64, 1, 1);
        VkMemoryBarrier host = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_SHADER_WRITE_BIT,
                                VK_ACCESS_HOST_READ_BIT};
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                             0, 1, &host, 0, 0, 0, 0);
        CHECK(vkEndCommandBuffer(cmd));
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                           .pCommandBuffers = &cmd};
        CHECK(vkQueueSubmit(queue, 1, &si, 0));
        CHECK(vkQueueWaitIdle(queue));
        for (uint32_t i = 0; i < READS; i++)
            for (unsigned k = 0; k < sizeof(reads) / sizeof(*reads); k++) {
                const uint8_t *e = reads[k];
                const uint64_t first = (uint64_t)(words[i] / e[3]) * e[3] + e[2];
                const int whole = first + e[1] <= range;
                if (first + e[1] > 0x40000000u) continue; /* offsets are 32 bits */
                for (int c = 0; c < e[1]; c++) {
                    const uint32_t got = out[i * 32 + e[0] + c];
                    const int in = first + c < range;
                    const uint32_t want = in ? data[OFFSET / 4 + first + c] : 0;
                    in ? inside++ : outside++;
                    /* A vector that is partly outside may be zero as a whole. */
                    if (got == want || (in && !whole && !got)) continue;
                    if (wrong++ < 8)
                        printf("range %u words, word %llu of a read of %d: %#x, not %#x\n", range,
                               (unsigned long long)first + c, e[1], got, want);
                }
            }
    }
    printf("inside=%d outside=%d\nwrong=%d\n", inside, outside, wrong);
    vkDeviceWaitIdle(device);
    vkDestroyDevice(device, 0);
    vkDestroyInstance(instance, 0);
    return 0;
}
