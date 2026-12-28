/* robustBufferAccess2 with arrays of buffers: each buffer has to be checked
 * against its own size, and a read outside it has to return zero.
 *   moltenvk-robust-buffers SHADER.spv CASE */
#include <vulkan/vulkan.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { \
    fprintf(stderr, "%s: %d\n", #call, r); return 1; } } while (0)

enum { LANES = 256, BUFFERS = 4, SPACING = 1024, UNSIZED = 1000 };

static VkPhysicalDevice physical;
static VkDevice device;

static VkBuffer create_buffer(VkDeviceSize size, VkBufferUsageFlags usage, uint32_t **data) {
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
        vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)data)) exit(2);
    return buffer;
}

static uint32_t word_at(uint32_t buffer, uint32_t byte) { return 0x40000000u | (buffer * SPACING + byte) / 4; }

/* The value a read must return, or zero when any byte of it is outside. */
static uint32_t expected(int which, uint32_t buffer, uint32_t element, const uint32_t *sizes) {
    uint64_t at = 0;
    switch (which) {
    case 0: at = 16 + 16ull * element; break;
    case 1: case 2: case 6: at = 4ull * element; break;
    case 3: at = 16 + 16ull * element; return at + 16 <= sizes[buffer] ? word_at(buffer, (uint32_t)at) : 0;
    case 4: at = 16 + 48ull * (element >> 2) + 16 + 4 * (element & 3); break;
    case 5: {
        uint64_t column = 80ull * element + 16, tail = 80ull * element + 64;
        // The matrix is in range as a whole or not.
        return (tail <= sizes[0] ? word_at(0, (uint32_t)column + 4) : 0) |
               (tail + 4 <= sizes[0] ? word_at(0, (uint32_t)tail) : 0);
    }
    }
    return at + 4 <= sizes[buffer] ? word_at(buffer, (uint32_t)at) : 0;
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    int which = atoi(argv[2]);
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t one = 1;
    CHECK(vkEnumeratePhysicalDevices(instance, &one, &physical));

    VkPhysicalDeviceRobustness2FeaturesEXT robust = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT};
    VkPhysicalDeviceVulkan12Features indexing = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
        .pNext = &robust};
    VkPhysicalDeviceFeatures2 features = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &indexing};
    vkGetPhysicalDeviceFeatures2(physical, &features);
    if (!robust.robustBufferAccess2 || !robust.nullDescriptor || !indexing.runtimeDescriptorArray) {
        fputs("robustBufferAccess2, nullDescriptor or runtimeDescriptorArray is missing\n", stderr);
        return 1;
    }
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueCount = 1, .pQueuePriorities = &priority};
    const char *extensions[] = {"VK_KHR_portability_subset", "VK_EXT_robustness2"};
    VkDeviceCreateInfo device_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &features,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
        .enabledExtensionCount = 2, .ppEnabledExtensionNames = extensions};
    CHECK(vkCreateDevice(physical, &device_info, NULL, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    int uniform = which == 0 || which == 3, unsized = which == 2 || which == 3 || which == 6;
    VkDescriptorType type = uniform ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
    uint32_t buffers = which == 5 ? 1 : BUFFERS;
    // Different sizes, the first neither the largest nor the smallest. One is left null.
    uint32_t sizes[BUFFERS] = {84, 208, 20, 0};
    if (which == 4) { sizes[0] = 16 + 48 + 16 + 8; sizes[1] = 16 + 5 * 48; sizes[2] = 16; }
    if (which == 5) sizes[0] = 80 * 3 + 64;

    uint32_t *results, *lanes, *words;
    VkBufferUsageFlags usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT;
    VkBuffer result_buffer = create_buffer(LANES * 8, usage, &results);
    VkBuffer lane_buffer = create_buffer(LANES * 8, usage, &lanes);
    VkBuffer input = create_buffer(BUFFERS * SPACING, usage, &words);
    memset(results, 0xff, LANES * 8);
    for (uint32_t i = 0; i < BUFFERS * SPACING / 4; i++) words[i] = 0x40000000u | i;
    for (uint32_t i = 0; i < LANES; i++) {
        static const uint32_t far[] = {0xffffffffu, 0x80000000u, 0x40000000u, 0x10000001u};
        uint32_t element = i / BUFFERS;
        if (element >= 60) element = far[element - 60];
        if (which == 4 && (element & 3) == 3) element--;
        lanes[i * 2] = i % buffers;
        lanes[i * 2 + 1] = element;
    }

    VkDescriptorSetLayoutBinding fixed_bindings[2] = {
        {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL}};
    VkDescriptorSetLayoutBinding array_binding = {0, type, unsized ? UNSIZED : buffers, VK_SHADER_STAGE_COMPUTE_BIT, NULL};
    VkDescriptorBindingFlags flags = VK_DESCRIPTOR_BINDING_VARIABLE_DESCRIPTOR_COUNT_BIT;
    VkDescriptorSetLayoutBindingFlagsCreateInfo flags_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
        .bindingCount = 1, .pBindingFlags = &flags};
    VkDescriptorSetLayoutCreateInfo layout_infos[2] = {
        {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 2, .pBindings = fixed_bindings},
        {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .pNext = unsized ? &flags_info : NULL,
         .bindingCount = 1, .pBindings = &array_binding}};
    VkDescriptorSetLayout layouts[2];
    for (int i = 0; i < 2; i++) CHECK(vkCreateDescriptorSetLayout(device, &layout_infos[i], NULL, &layouts[i]));
    VkDescriptorPoolSize pool_sizes[] = {{VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2 + UNSIZED}, {VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, UNSIZED}};
    VkDescriptorPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 2, .poolSizeCount = 2, .pPoolSizes = pool_sizes};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    uint32_t counts[2] = {0, buffers};
    VkDescriptorSetVariableDescriptorCountAllocateInfo counts_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_VARIABLE_DESCRIPTOR_COUNT_ALLOCATE_INFO,
        .descriptorSetCount = 2, .pDescriptorCounts = counts};
    VkDescriptorSetAllocateInfo allocate_sets = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .pNext = unsized ? &counts_info : NULL, .descriptorPool = pool, .descriptorSetCount = 2, .pSetLayouts = layouts};
    VkDescriptorSet sets[2];
    CHECK(vkAllocateDescriptorSets(device, &allocate_sets, sets));
    VkDescriptorBufferInfo fixed[2] = {{result_buffer, 0, VK_WHOLE_SIZE}, {lane_buffer, 0, VK_WHOLE_SIZE}};
    VkDescriptorBufferInfo ranges[BUFFERS];
    for (uint32_t i = 0; i < buffers; i++)
        ranges[i] = sizes[i] ? (VkDescriptorBufferInfo){input, i * SPACING, sizes[i]}
                             : (VkDescriptorBufferInfo){VK_NULL_HANDLE, 0, VK_WHOLE_SIZE};
    VkWriteDescriptorSet writes[2] = {
        {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = sets[0], .descriptorCount = 2,
         .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = fixed},
        {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = sets[1], .descriptorCount = buffers,
         .descriptorType = type, .pBufferInfo = ranges}};
    vkUpdateDescriptorSets(device, 2, writes, 0, NULL);

    static uint32_t code[65536];
    FILE *file = fopen(argv[1], "rb");
    if (!file) return 2;
    size_t bytes = fread(code, 1, sizeof(code), file);
    fclose(file);
    VkShaderModuleCreateInfo module_info = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = bytes, .pCode = code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, NULL, &module));
    VkPipelineLayoutCreateInfo pipeline_layout_info = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 2, .pSetLayouts = layouts};
    VkPipelineLayout pipeline_layout;
    CHECK(vkCreatePipelineLayout(device, &pipeline_layout_info, NULL, &pipeline_layout));
    VkComputePipelineCreateInfo pipeline_info = {.sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                  .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"},
        .layout = pipeline_layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, NULL, &pipeline));

    VkCommandPoolCreateInfo command_pool_info = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool command_pool;
    CHECK(vkCreateCommandPool(device, &command_pool_info, NULL, &command_pool));
    VkCommandBufferAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = command_pool, .commandBufferCount = 1};
    VkCommandBuffer command;
    CHECK(vkAllocateCommandBuffers(device, &allocate, &command));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &begin));
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline_layout, 0, 2, sets, 0, NULL);
    vkCmdDispatch(command, LANES, 1, 1);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &submit, VK_NULL_HANDLE));
    CHECK(vkQueueWaitIdle(queue));

    unsigned wrong = 0;
    if (which == 6) {
        // Every word inside a buffer was written, and nothing outside one.
        for (uint32_t i = 0; i < BUFFERS * SPACING / 4; i++) {
            uint32_t buffer = i * 4 / SPACING, element = i % (SPACING / 4);
            uint32_t want = element < 60 && element * 4 + 4 <= sizes[buffer] ? 9 : 0x40000000u | i;
            if (words[i] != want && wrong++ < 8)
                fprintf(stderr, "buffer %u word %u: %#x, expected %#x\n", buffer, element, words[i], want);
        }
    } else {
        for (uint32_t i = 0; i < LANES; i++) {
            uint32_t buffer = lanes[i * 2], element = lanes[i * 2 + 1];
            uint32_t want = expected(which, buffer, element, sizes);
            if (results[i * 2] != want && wrong++ < 8)
                fprintf(stderr, "buffer %u element %#x: %#x, expected %#x\n", buffer, element, results[i * 2], want);
            if ((which == 1 || which == 2) && results[i * 2 + 1] != sizes[buffer] / 4 && wrong++ < 8)
                fprintf(stderr, "buffer %u length: %u, expected %u\n", buffer, results[i * 2 + 1], sizes[buffer] / 4);
        }
    }
    printf("%u wrong\n", wrong);
    return wrong != 0;
}
