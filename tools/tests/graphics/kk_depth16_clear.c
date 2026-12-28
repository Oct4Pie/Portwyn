/* Clears a D16 image to values between two steps and draws at the same depth
 * with an EQUAL test. kk_depth16_clear VERT.spv FRAG.spv; exits with the
 * number of wrong values. */
#include <math.h>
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
#define SIZE 16

static VkDevice device;
static VkPhysicalDevice physical;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static VkImageView attachment(VkFormat format, VkImageUsageFlags usage, VkImageAspectFlags aspect,
                              VkImage *image) {
    VkImageCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0, 0, VK_IMAGE_TYPE_2D, format,
                              {SIZE, SIZE, 1}, 1, 1, VK_SAMPLE_COUNT_1_BIT,
                              VK_IMAGE_TILING_OPTIMAL, usage | VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    CHECK(vkCreateImage(device, &info, 0, image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, *image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindImageMemory(device, *image, memory, 0));
    VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = *image,
                                       .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
                                       .subresourceRange = {aspect, 0, 1, 0, 1}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &view_info, 0, &view));
    return view;
}

static VkShaderModule load(const char *path) {
    static uint32_t code[8192];
    FILE *f = fopen(path, "rb");
    if (!f) exit(255);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

int main(int argc, char **argv) {
    if (argc != 3) return 255;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .dynamicRendering = VK_TRUE};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkImage images[2];
    VkImageView color = attachment(VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
                                   VK_IMAGE_ASPECT_COLOR_BIT, &images[0]);
    VkImageView depth = attachment(VK_FORMAT_D16_UNORM, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT,
                                   VK_IMAGE_ASPECT_DEPTH_BIT, &images[1]);
    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 4096,
                                      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    VkMemoryAllocateInfo allocate = {
        VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
        memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    uint8_t *data;
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&data));

    VkPushConstantRange push = {VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(float)};
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .pushConstantRangeCount = 1,
                                              .pPushConstantRanges = &push};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkPipelineShaderStageCreateInfo stages[2] = {
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT,
         load(argv[1]), "main"},
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT,
         load(argv[2]), "main"}};
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkViewport viewport = {0, 0, SIZE, SIZE, 0, 1};
    VkRect2D area = {{0, 0}, {SIZE, SIZE}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineDepthStencilStateCreateInfo test = {
        VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, .depthTestEnable = VK_TRUE,
        .depthCompareOp = VK_COMPARE_OP_EQUAL};
    VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &write};
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               .colorAttachmentCount = 1,
                                               .pColorAttachmentFormats = &format,
                                               .depthAttachmentFormat = VK_FORMAT_D16_UNORM};
    VkGraphicsPipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering, .stageCount = 2,
        .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pViewportState = &viewports, .pRasterizationState = &raster, .pMultisampleState = &samples,
        .pDepthStencilState = &test, .pColorBlendState = &blend, .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &pipeline_info, 0, &pipeline));
    VkCommandPoolCreateInfo pool_info = {
        VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
        VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer command;
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));

    int wrong = 0, values = 0;
    for (int i = 0; i < 203; i++) {
        static const float fixed[] = {0.5f, 0.0f, 1.0f};
        float z = i < 3 ? fixed[i] : ((i - 3) * 327 + (i % 2 ? 0.75f : 0.2f)) / 65535.0f;
        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(command, &begin));
        VkImageMemoryBarrier barriers[2];
        for (int j = 0; j < 2; j++)
            barriers[j] = (VkImageMemoryBarrier){
                VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, images[j],
                {j ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                             VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 2, barriers);
        VkRenderingAttachmentInfo c = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = color, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
        VkRenderingAttachmentInfo d = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = depth, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
                                       .clearValue.depthStencil.depth = z};
        VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                .layerCount = 1, .colorAttachmentCount = 1,
                                .pColorAttachments = &c, .pDepthAttachment = &d};
        vkCmdBeginRendering(command, &pass);
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        vkCmdPushConstants(command, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(z), &z);
        vkCmdDraw(command, 3, 1, 0, 0);
        vkCmdEndRendering(command);
        VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                               VK_ACCESS_MEMORY_READ_BIT};
        vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                             VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
        for (int j = 0; j < 2; j++) {
            VkBufferImageCopy copy = {
                .bufferOffset = 2048 * j,
                .imageSubresource = {j ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT, 0,
                                     0, 1},
                .imageExtent = {SIZE, SIZE, 1}};
            vkCmdCopyImageToBuffer(command, images[j], VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
        }
        CHECK(vkEndCommandBuffer(command));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &command};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));
        uint16_t stored;
        memcpy(&stored, data + 2048, sizeof(stored));
        unsigned expected = (unsigned)floor((double)z * 65535 + 0.5);
        values++;
        if (stored != expected || !data[3]) {
            if (wrong++ < 5)
                printf("clear %.8f: stored %u, expected %u, equal draw %s\n", z, stored, expected,
                       data[3] ? "passed" : "failed");
        }
    }
    printf("values=%d wrong=%d\n", values, wrong);
    return wrong > 200 ? 200 : wrong;
}
