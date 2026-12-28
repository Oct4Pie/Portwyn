/* Wave reductions and gradients the shader converter gets wrong or refuses.
 * kk_wave_gradients COMP.spv prints how many results differ. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <vulkan/vulkan.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)
#define LEVELS 4

static VkDevice device;
static VkPhysicalDeviceMemoryProperties memory;

static VkDeviceMemory allocate(VkMemoryRequirements need, VkMemoryPropertyFlags flags) {
    uint32_t type = 0;
    while (!(need.memoryTypeBits >> type & 1) ||
           (memory.memoryTypes[type].propertyFlags & flags) != flags)
        type++;
    VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, type};
    VkDeviceMemory result;
    CHECK(vkAllocateMemory(device, &info, 0, &result));
    return result;
}

/* An image whose level n holds (n + 1) / 5. */
static VkImageView levels(VkCommandBuffer command, VkFormat format, uint32_t layers) {
    const int depth = format == VK_FORMAT_D32_SFLOAT;
    VkImageAspectFlags aspect = depth ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT;
    VkImageCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0,
                              layers == 6 ? VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT : 0,
                              VK_IMAGE_TYPE_2D, format, {8, 8, 1}, LEVELS, layers, 1,
                              VK_IMAGE_TILING_OPTIMAL,
                              VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT};
    VkImage image;
    CHECK(vkCreateImage(device, &info, 0, &image));
    VkMemoryRequirements need;
    vkGetImageMemoryRequirements(device, image, &need);
    CHECK(vkBindImageMemory(device, image, allocate(need, 0), 0));
    VkImageMemoryBarrier barrier = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_TRANSFER_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {aspect, 0, LEVELS, 0, layers}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &barrier);
    for (uint32_t level = 0; level < LEVELS; level++) {
        const float value = (level + 1) / 5.0f;
        VkImageSubresourceRange range = {aspect, level, 1, 0, layers};
        VkClearColorValue color = {{value}};
        VkClearDepthStencilValue clear = {value};
        if (depth)
            vkCmdClearDepthStencilImage(command, image, VK_IMAGE_LAYOUT_GENERAL, &clear, 1, &range);
        else
            vkCmdClearColorImage(command, image, VK_IMAGE_LAYOUT_GENERAL, &color, 1, &range);
    }
    VkImageViewCreateInfo view_info = {
        VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, 0, 0, image,
        layers == 6 ? VK_IMAGE_VIEW_TYPE_CUBE : VK_IMAGE_VIEW_TYPE_2D, format, {0},
        {aspect, 0, LEVELS, 0, layers}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &view_info, 0, &view));
    return view;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    VkPhysicalDevice physical;
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    vkGetPhysicalDeviceMemoryProperties(physical, &memory);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                                          .queueCount = 1, .pQueuePriorities = &priority};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkCommandPoolCreateInfo command_pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool command_pool;
    CHECK(vkCreateCommandPool(device, &command_pool_info, 0, &command_pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                command_pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer command;
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
    VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &begin));

    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 1024,
                                      .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(device, buffer, &need);
    VkDeviceMemory host = allocate(need, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                             VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    CHECK(vkBindBufferMemory(device, buffer, host, 0));
    uint32_t *wrong;
    CHECK(vkMapMemory(device, host, 0, VK_WHOLE_SIZE, 0, (void **)&wrong));
    for (int i = 0; i < 72; i++) wrong[i] = ~0u;

    VkSamplerCreateInfo sampler_info = {VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
                                        .mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST,
                                        .compareOp = VK_COMPARE_OP_LESS_OR_EQUAL, .maxLod = 16};
    VkSampler samplers[2];
    CHECK(vkCreateSampler(device, &sampler_info, 0, &samplers[0]));
    sampler_info.compareEnable = VK_TRUE;
    CHECK(vkCreateSampler(device, &sampler_info, 0, &samplers[1]));

    VkDescriptorType kinds[] = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                                VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                                VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER};
    VkDescriptorSetLayoutBinding bindings[3];
    for (int i = 0; i < 3; i++)
        bindings[i] = (VkDescriptorSetLayoutBinding){i, kinds[i], 1, VK_SHADER_STAGE_COMPUTE_BIT};
    VkDescriptorSetLayoutCreateInfo set_layout_info = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 3,
        .pBindings = bindings};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_layout_info, 0, &set_layout));
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .setLayoutCount = 1, .pSetLayouts = &set_layout};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkDescriptorPoolSize sizes[] = {{kinds[0], 1}, {kinds[1], 2}};
    VkDescriptorPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                                            .maxSets = 1, .poolSizeCount = 2, .pPoolSizes = sizes};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, 0, &pool));
    VkDescriptorSetAllocateInfo set_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0, pool,
                                            1, &set_layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &set_info, &set));
    VkDescriptorBufferInfo range = {buffer, 0, VK_WHOLE_SIZE};
    VkDescriptorImageInfo images[] = {
        {samplers[0], levels(command, VK_FORMAT_R32_SFLOAT, 6), VK_IMAGE_LAYOUT_GENERAL},
        {samplers[1], levels(command, VK_FORMAT_D32_SFLOAT, 1), VK_IMAGE_LAYOUT_GENERAL}};
    VkWriteDescriptorSet writes[] = {
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 0, 0, 1, kinds[0], .pBufferInfo = &range},
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 1, 0, 1, kinds[1], &images[0]},
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 2, 0, 1, kinds[2], &images[1]}};
    vkUpdateDescriptorSets(device, 3, writes, 0, 0);

    static uint32_t code[16384];
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 2;
    VkShaderModuleCreateInfo module_info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                                            .codeSize = fread(code, 1, sizeof(code), f),
                                            .pCode = code};
    fclose(f);
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, 0, &module));
    VkComputePipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                  .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"},
        .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, 0, 1, &pipeline_info, 0, &pipeline));

    VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_TRANSFER_WRITE_BIT,
                               VK_ACCESS_SHADER_READ_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &barrier, 0, 0, 0, 0);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
    vkCmdDispatch(command, 1, 1, 1);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                           .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &submit, 0));
    CHECK(vkQueueWaitIdle(queue));

    int waves[5] = {0}, cube = 0, shadow = 0;
    for (int i = 0; i < 64; i++)
        for (int bit = 0; bit < 5; bit++) waves[bit] += wrong[i] >> bit & 1;
    const float *seen = (const float *)(wrong + 64);
    for (int level = 0; level < LEVELS; level++) {
        cube += !(fabsf(seen[level] - (level + 1) / 5.0f) < 0.01f);
        shadow += seen[4 + level] != (level >= 2);
    }
    printf("sum=%d branch=%d scan=%d cluster=%d float_cluster=%d cube=%d shadow=%d\n", waves[0],
           waves[1], waves[2], waves[3], waves[4], cube, shadow);
    return 0;
}
