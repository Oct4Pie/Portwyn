/* Out-of-range arguments a guest can send. The driver has to survive them, and
 * has to keep accepting the valid calls next to them.
 *   moltenvk-guest-ranges SHADER.spv CASE */
#include <vulkan/vulkan.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { \
    fprintf(stderr, "%s: %d\n", #call, r); return 1; } } while (0)
#define EXPECT(condition) do { if (!(condition)) { \
    fprintf(stderr, "expected %s\n", #condition); return 1; } } while (0)

static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandBuffer command;

static int create_device(void) {
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t count = 1;
    CHECK(vkEnumeratePhysicalDevices(instance, &count, &physical));
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueCount = 1, .pQueuePriorities = &priority};
    VkPhysicalDeviceVulkan12Features features = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
        .hostQueryReset = VK_TRUE};
    const char *portability = "VK_KHR_portability_subset";
    VkDeviceCreateInfo device_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &features,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
        .enabledExtensionCount = 1, .ppEnabledExtensionNames = &portability};
    CHECK(vkCreateDevice(physical, &device_info, NULL, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, NULL, &pool));
    VkCommandBufferAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool, .commandBufferCount = 1};
    CHECK(vkAllocateCommandBuffers(device, &allocate, &command));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &begin));
    return 0;
}

static int submit(void) {
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo info = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &info, VK_NULL_HANDLE));
    CHECK(vkQueueWaitIdle(queue));
    return 0;
}

static VkBuffer create_buffer(VkDeviceSize size, VkBufferUsageFlags usage, void **data) {
    VkBufferCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    VkBuffer buffer;
    if (vkCreateBuffer(device, &info, NULL, &buffer)) exit(2);
    VkMemoryRequirements needs;
    vkGetBufferMemoryRequirements(device, buffer, &needs);
    VkPhysicalDeviceMemoryProperties types;
    vkGetPhysicalDeviceMemoryProperties(physical, &types);
    VkMemoryPropertyFlags wanted = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t type = 0;
    while (!(needs.memoryTypeBits & (1u << type)) || (types.memoryTypes[type].propertyFlags & wanted) != wanted) type++;
    VkMemoryAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = needs.size, .memoryTypeIndex = type};
    VkDeviceMemory memory;
    if (vkAllocateMemory(device, &allocate, NULL, &memory) || vkBindBufferMemory(device, buffer, memory, 0) ||
        (data && vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, data))) exit(2);
    return buffer;
}

static int queries(const char *name) {
    VkQueryPoolCreateInfo info = {.sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
        .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 8};
    VkQueryPool pool;
    CHECK(vkCreateQueryPool(device, &info, NULL, &pool));
    uint64_t values[8] = {0};
    if (!strcmp(name, "query-host-reset")) {
        vkResetQueryPool(device, pool, 0x20000000, 4);
        vkResetQueryPool(device, pool, 6, 0xffffffff);
        return 0;
    }
    if (!strcmp(name, "query-results")) {
        VkQueryResultFlags flags = VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_PARTIAL_BIT;
        EXPECT(vkGetQueryPoolResults(device, pool, 0x20000000, 1, sizeof(values), values, 8, flags) < 0);
        EXPECT(vkGetQueryPoolResults(device, pool, 6, 3, sizeof(values), values, 8, flags) < 0);
        EXPECT(vkGetQueryPoolResults(device, pool, 0, 8, sizeof(values) - 1, values, 8, flags) < 0);
        EXPECT(vkGetQueryPoolResults(device, pool, 0, 2, sizeof(values), values, UINT64_MAX - 7, flags) < 0);
        EXPECT(vkGetQueryPoolResults(device, pool, 0, 8, sizeof(values), values, 8, flags) >= 0);
        return 0;
    }
    vkCmdResetQueryPool(command, pool, 0, 8);
    if (!strcmp(name, "query-commands")) {
        vkCmdResetQueryPool(command, pool, 0x20000000, 4);
        vkCmdWriteTimestamp(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, pool, 0x20000000);
        VkBuffer out = create_buffer(4096, VK_BUFFER_USAGE_TRANSFER_DST_BIT, NULL);
        vkCmdCopyQueryPoolResults(command, pool, 0x20000000, 4, out, 0, 8, VK_QUERY_RESULT_64_BIT);
    }
    vkCmdWriteTimestamp(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, pool, 7);
    if (submit()) return 1;
    CHECK(vkGetQueryPoolResults(device, pool, 7, 1, 8, values, 8, VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
    EXPECT(values[0]);
    return 0;
}

static int texel_views(void) {
    VkBuffer buffer = create_buffer(1ull << 30, VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT, NULL);
    VkDescriptorSetLayoutBinding binding = {.descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
        .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT};
    VkDescriptorSetLayoutCreateInfo layout_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 1, .pBindings = &binding};
    VkDescriptorSetLayout layout;
    CHECK(vkCreateDescriptorSetLayout(device, &layout_info, NULL, &layout));
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, 1};
    VkDescriptorPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &size};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    VkDescriptorSetAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 1, .pSetLayouts = &layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &allocate, &set));
    // A range below one texel, more texels than Metal takes, and valid ones.
    const struct { VkFormat format; VkDeviceSize range; } views[] = {
        {VK_FORMAT_R32G32B32A32_SFLOAT, 4}, {VK_FORMAT_R8_UNORM, VK_WHOLE_SIZE}, {VK_FORMAT_R8_UINT, 1ull << 30},
        {VK_FORMAT_R32G32B32A32_SFLOAT, 16}, {VK_FORMAT_R8_UNORM, 1ull << 28}, {VK_FORMAT_R32_UINT, VK_WHOLE_SIZE}};
    for (unsigned i = 0; i < sizeof(views) / sizeof(views[0]); i++) {
        VkBufferViewCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, .buffer = buffer,
            .format = views[i].format, .range = views[i].range};
        VkBufferView view;
        CHECK(vkCreateBufferView(device, &info, NULL, &view));
        VkWriteDescriptorSet write = {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
            .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, .pTexelBufferView = &view};
        vkUpdateDescriptorSets(device, 1, &write, 0, NULL);
    }
    return 0;
}

static int dispatch(const char *path, const char *name) {
    static uint32_t code[65536];
    FILE *file = fopen(path, "rb");
    if (!file) return 2;
    size_t bytes = fread(code, 1, sizeof(code), file);
    fclose(file);
    VkShaderModuleCreateInfo module_info = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = bytes, .pCode = code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, NULL, &module));
    VkDescriptorSetLayoutBinding bindings[3];
    for (unsigned i = 0; i < 3; i++) bindings[i] = (VkDescriptorSetLayoutBinding){.binding = i,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = i < 2 ? 3 : 1,
        .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT};
    VkDescriptorSetLayoutCreateInfo set_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 3, .pBindings = bindings};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, NULL, &set_layout));
    VkPushConstantRange range = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 8};
    VkPipelineLayoutCreateInfo layout_info = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &set_layout, .pushConstantRangeCount = 1, .pPushConstantRanges = &range};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, NULL, &layout));
    VkComputePipelineCreateInfo pipeline_info = {.sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT,
            .module = module, .pName = "main"}, .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, NULL, &pipeline));
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 14};
    VkDescriptorPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 2, .poolSizeCount = 1, .pPoolSizes = &size};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    VkDescriptorSet sets[2];
    VkDescriptorSetLayout layouts[2] = {set_layout, set_layout};
    VkDescriptorSetAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 2, .pSetLayouts = layouts};
    CHECK(vkAllocateDescriptorSets(device, &allocate, sets));

    uint32_t *words;
    VkBuffer buffer = create_buffer(4096, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, (void **)&words);
    VkDescriptorBufferInfo infos[7];
    for (unsigned i = 0; i < 7; i++) {
        infos[i] = (VkDescriptorBufferInfo){buffer, i * 256, 256};
        words[i * 64] = 100 + i;
    }
    // One write and one copy run from binding 0 into binding 1. Both are valid.
    VkWriteDescriptorSet writes[2] = {
        {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = sets[0], .descriptorCount = 6,
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = infos},
        {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = sets[0], .dstBinding = 2, .descriptorCount = 1,
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &infos[6]}};
    vkUpdateDescriptorSets(device, 2, writes, 0, NULL);
    VkCopyDescriptorSet copies[2] = {
        {.sType = VK_STRUCTURE_TYPE_COPY_DESCRIPTOR_SET, .srcSet = sets[0], .srcArrayElement = 1,
            .dstSet = sets[1], .dstArrayElement = 1, .descriptorCount = 6},
        {.sType = VK_STRUCTURE_TYPE_COPY_DESCRIPTOR_SET, .srcSet = sets[0], .dstSet = sets[1], .descriptorCount = 1}};
    vkUpdateDescriptorSets(device, 0, NULL, 2, copies);
    if (!strcmp(name, "descriptors")) {
        VkWriteDescriptorSet bad = writes[1];
        bad.dstSet = sets[1];
        bad.dstArrayElement = 0x4000000;
        vkUpdateDescriptorSets(device, 1, &bad, 0, NULL);
        bad.dstArrayElement = 0;
        bad.dstBinding = 77;
        vkUpdateDescriptorSets(device, 1, &bad, 0, NULL);
        bad.dstBinding = 1;
        bad.dstArrayElement = 3;
        bad.descriptorCount = 100000;
        VkDescriptorBufferInfo *many = malloc(100000 * sizeof(*many));
        for (unsigned i = 0; i < 100000; i++) many[i] = infos[6];
        bad.pBufferInfo = many;
        vkUpdateDescriptorSets(device, 1, &bad, 0, NULL);
        VkCopyDescriptorSet bad_copy = copies[1];
        bad_copy.srcArrayElement = 0x4000000;
        vkUpdateDescriptorSets(device, 0, NULL, 1, &bad_copy);
        bad_copy.srcArrayElement = 0;
        bad_copy.dstArrayElement = 0x4000000;
        vkUpdateDescriptorSets(device, 0, NULL, 1, &bad_copy);
    }
    struct { uint32_t add, at; } push = {1000, 0};
    vkCmdPushConstants(command, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 8, &push);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &sets[1], 0, NULL);
    if (!strcmp(name, "push-constants")) {
        void *data = calloc(1, 1 << 20);
        vkCmdPushConstants(command, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0xffffff00u, 0x200, data);
        vkCmdPushConstants(command, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 1 << 20, data);
    }
    if (!strcmp(name, "set-index"))
        vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0x10000000, 1, &sets[1], 0, NULL);
    if (!strcmp(name, "vertex-buffer")) {
        VkDeviceSize zero = 0;
        vkCmdBindVertexBuffers(command, 0x1000000, 1, &buffer, &zero);
    }
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdDispatch(command, 1, 1, 1);
    if (!strcmp(name, "set-after-fill")) {
        // The driver's own fill uses the encoder's buffer slots. The set stays bound.
        vkCmdFillBuffer(command, create_buffer(4096, VK_BUFFER_USAGE_TRANSFER_DST_BIT, NULL), 0, VK_WHOLE_SIZE, 0);
        push.at = 8;
        vkCmdPushConstants(command, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 8, &push);
        vkCmdDispatch(command, 1, 1, 1);
    }
    if (submit()) return 1;
    for (unsigned i = 0; i < 6; i++) if (words[6 * 64 + push.at + i] != 1100 + i) {
        fprintf(stderr, "descriptor %u: %u, expected %u\n", i, words[6 * 64 + push.at + i], 1100 + i);
        return 1;
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 3 || create_device()) return 2;
    int failed = !strncmp(argv[2], "query", 5) ? queries(argv[2]) :
        !strcmp(argv[2], "texel-views") ? texel_views() : dispatch(argv[1], argv[2]);
    if (!failed) puts("PASS");
    return failed;
}
