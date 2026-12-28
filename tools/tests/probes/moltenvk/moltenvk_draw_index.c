/* gl_DrawID in an indirect call: between draws that fetch vertices, and in
 * a multiview pass, which restarts the Metal render pass before the draws.
 *   moltenvk-draw-index DRAW_ID.spv FETCH.spv */
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { \
    fprintf(stderr, "%s: %d\n", #call, r); return 1; } } while (0)

static VkPhysicalDevice physical;
static VkDevice device;
static VkPipelineLayout layout;

// Binds `buffers` vertex buffers and reads the last one.
static VkResult create_pipeline(const char *path, unsigned buffers, unsigned views, VkPipeline *pipeline) {
    static uint32_t code[65536];
    FILE *file = fopen(path, "rb");
    if (!file) return VK_ERROR_UNKNOWN;
    size_t bytes = fread(code, 1, sizeof(code), file);
    fclose(file);
    VkShaderModuleCreateInfo module_info = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = bytes, .pCode = code};
    VkShaderModule module;
    if (vkCreateShaderModule(device, &module_info, NULL, &module)) return VK_ERROR_UNKNOWN;
    VkPipelineShaderStageCreateInfo stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = module, .pName = "main"};
    VkVertexInputBindingDescription bindings[32];
    for (unsigned i = 0; i < buffers; i++)
        bindings[i] = (VkVertexInputBindingDescription){i, 4, VK_VERTEX_INPUT_RATE_VERTEX};
    VkVertexInputAttributeDescription attribute = {0, buffers - 1, VK_FORMAT_R32_UINT, 0};
    VkPipelineVertexInputStateCreateInfo input = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = buffers, .pVertexBindingDescriptions = bindings,
        .vertexAttributeDescriptionCount = buffers > 0, .pVertexAttributeDescriptions = &attribute};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkPipelineRasterizationStateCreateInfo raster = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .rasterizerDiscardEnable = VK_TRUE, .lineWidth = 1};
    VkPipelineRenderingCreateInfo rendering = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
        .viewMask = views};
    VkGraphicsPipelineCreateInfo info = {.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .pNext = &rendering, .stageCount = 1, .pStages = &stage, .pVertexInputState = &input,
        .pInputAssemblyState = &assembly, .pRasterizationState = &raster, .layout = layout};
    return vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &info, NULL, pipeline);
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t count = 1;
    CHECK(vkEnumeratePhysicalDevices(instance, &count, &physical));
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueCount = 1, .pQueuePriorities = &priority};
    VkPhysicalDeviceVulkan13Features features13 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
        .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceVulkan11Features features11 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
        .pNext = &features13, .multiview = VK_TRUE, .shaderDrawParameters = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.multiDrawIndirect = VK_TRUE, .vertexPipelineStoresAndAtomics = VK_TRUE};
    const char *portability = "VK_KHR_portability_subset";
    VkDeviceCreateInfo device_info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &features11,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info, .pEnabledFeatures = &features,
        .enabledExtensionCount = 1, .ppEnabledExtensionNames = &portability};
    CHECK(vkCreateDevice(physical, &device_info, NULL, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkBufferCreateInfo buffer_info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 4096,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &buffer_info, NULL, &buffer));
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
    CHECK(vkAllocateMemory(device, &allocate, NULL, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    uint32_t *words;
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&words));
    // Results at 0, indirect commands at 1024, vertices at 2048.
    for (unsigned i = 0; i < 3; i++) ((VkDrawIndirectCommand *)(words + 256))[i] = (VkDrawIndirectCommand){3, 1, 0, 0};
    for (unsigned i = 0; i < 64; i++) words[512 + i] = 777;

    VkDescriptorSetLayoutBinding binding = {.descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_VERTEX_BIT};
    VkDescriptorSetLayoutCreateInfo set_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 1, .pBindings = &binding};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, NULL, &set_layout));
    VkPipelineLayoutCreateInfo layout_info = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &set_layout};
    CHECK(vkCreatePipelineLayout(device, &layout_info, NULL, &layout));
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1};
    VkDescriptorPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &size};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    VkDescriptorSetAllocateInfo set_allocate = {.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 1, .pSetLayouts = &set_layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &set_allocate, &set));
    VkDescriptorBufferInfo results = {buffer, 0, 256};
    VkWriteDescriptorSet write = {.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
        .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &results};
    vkUpdateDescriptorSets(device, 1, &write, 0, NULL);

    // Vertex buffer 9 has the Metal index that gl_DrawID gets without vertex buffers.
    VkPipeline draw_id, multiview, fetch;
    CHECK(create_pipeline(argv[1], 0, 0, &draw_id));
    CHECK(create_pipeline(argv[1], 0, 3, &multiview));
    CHECK(create_pipeline(argv[2], 10, 0, &fetch));
    int failed = 0;
    VkCommandPoolCreateInfo command_info = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool command_pool;
    CHECK(vkCreateCommandPool(device, &command_info, NULL, &command_pool));
    VkCommandBufferAllocateInfo command_allocate = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = command_pool, .commandBufferCount = 2};
    VkCommandBuffer commands[2];
    CHECK(vkAllocateCommandBuffers(device, &command_allocate, commands));
    for (unsigned pass = 0; pass < 2; pass++) {
        VkCommandBuffer command = commands[pass];
        VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(command, &begin));
        VkRenderingInfo rendering = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, {16, 16}},
            .layerCount = 1, .viewMask = pass ? 3 : 0};
        vkCmdBeginRendering(command, &rendering);
        vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_GRAPHICS, layout, 0, 1, &set, 0, NULL);
        if (pass) {
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, multiview);
            vkCmdDrawIndirect(command, buffer, 1024, 3, sizeof(VkDrawIndirectCommand));
        } else {
            for (uint32_t i = 0; i < 10; i++) {
                VkDeviceSize offset = 2048;
                vkCmdBindVertexBuffers(command, i, 1, &buffer, &offset);
            }
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, fetch);
            vkCmdDraw(command, 3, 1, 0, 0);
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, draw_id);
            vkCmdDrawIndirect(command, buffer, 1024, 3, sizeof(VkDrawIndirectCommand));
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, fetch);
            vkCmdDraw(command, 3, 1, 0, 1);
        }
        vkCmdEndRendering(command);
        CHECK(vkEndCommandBuffer(command));
        for (unsigned i = 16; i < 64; i++) words[i] = 0;
        VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &command};
        CHECK(vkQueueSubmit(queue, 1, &submit, VK_NULL_HANDLE));
        CHECK(vkQueueWaitIdle(queue));
        printf("%s draws %u %u %u\n", pass ? "multiview" : "one view", words[16], words[17], words[18]);
        failed |= words[16] != 1 || words[17] != 2 || words[18] != 3;
    }
    printf("fetched %u %u\n", words[0], words[1]);
    failed |= words[0] != 777 || words[1] != 777;
    puts(failed ? "FAIL" : "PASS");
    return failed;
}
