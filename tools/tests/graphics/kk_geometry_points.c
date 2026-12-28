/* Geometry shaders that emit many points without a loop.
 * kk_geometry_points VERT.spv FRAG.spv GEOM.spv...; each of the last fills the
 * image. Exits with 1 if a pixel is missing. */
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
#define MIN(a, b) ((a) < (b) ? (a) : (b))
#define MAX(a, b) ((a) > (b) ? (a) : (b))
#define COUNT(a) (sizeof(a) / sizeof(*(a)))
#define SIZE 32

static VkDevice device;
static VkPhysicalDevice physical;
static VkQueue queue;
static VkCommandPool pool;
static VkCommandBuffer command;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static VkShaderModule load(const char *path) {
    static uint32_t code[1 << 16];
    FILE *f = fopen(path, "rb");
    if (!f) exit(255);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

static VkBuffer mapped_buffer(VkDeviceSize size, VkBufferUsageFlags usage, uint32_t **data) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    VkMemoryAllocateInfo allocate = {
        VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
        memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)data));
    return buffer;
}

static void barrier(void) {
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
}

static void begin(void) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkResetCommandPool(device, pool, 0));
    CHECK(vkBeginCommandBuffer(command, &info));
}

static void submit(void) {
    barrier();
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo info = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                         .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &info, 0));
    CHECK(vkQueueWaitIdle(queue));
}

static void to_general(VkImage image, VkImageAspectFlags aspects) {
    VkImageMemoryBarrier general = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {aspects, 0, VK_REMAINING_MIP_LEVELS, 0, VK_REMAINING_ARRAY_LAYERS}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &general);
}

static VkImage image(VkFormat format, uint32_t size, VkImageUsageFlags usage) {
    VkImageCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0, 0, VK_IMAGE_TYPE_2D, format,
                              {size, size, 1}, 1, 1, VK_SAMPLE_COUNT_1_BIT,
                              VK_IMAGE_TILING_OPTIMAL, usage};
    VkImage image;
    CHECK(vkCreateImage(device, &info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindImageMemory(device, image, memory, 0));
    return image;
}

static VkImageView view(VkImage image, VkFormat format, VkImageAspectFlags aspect) {
    VkImageViewCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
                                  .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
                                  .subresourceRange = {aspect, 0, 1, 0, 1}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &info, 0, &view));
    return view;
}

static void create_device(void) {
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
    VkPhysicalDeviceVulkan13Features extra = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES, .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.geometryShader = VK_TRUE,
                                         .shaderTessellationAndGeometryPointSize = VK_TRUE};
    VkDeviceCreateInfo info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &extra,
                               .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                               .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

int main(int argc, char **argv) {
    if (argc < 4) return 255;
    create_device();
    const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkImage target = image(format, SIZE, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                                             VK_IMAGE_USAGE_TRANSFER_SRC_BIT);
    VkImageView target_view = view(target, format, VK_IMAGE_ASPECT_COLOR_BIT);
    uint32_t *pixels;
    VkBuffer buffer = mapped_buffer(SIZE * SIZE * 4, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &pixels);
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    int wrong = 0;
    for (int shader = 3; shader < argc; shader++) {
        VkPipelineShaderStageCreateInfo stages[3];
        static const VkShaderStageFlagBits bits[3] = {
            VK_SHADER_STAGE_VERTEX_BIT, VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_GEOMETRY_BIT};
        for (int i = 0; i < 3; i++)
            stages[i] = (VkPipelineShaderStageCreateInfo){
                VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, bits[i],
                load(argv[i < 2 ? i + 1 : shader]), "main"};
        VkPipelineVertexInputStateCreateInfo input = {
            VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        VkPipelineInputAssemblyStateCreateInfo assembly = {
            VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .topology = VK_PRIMITIVE_TOPOLOGY_POINT_LIST};
        VkViewport viewport = {0, 0, SIZE, SIZE, 0, 1};
        VkRect2D area = {{0, 0}, {SIZE, SIZE}};
        VkPipelineViewportStateCreateInfo viewports = {
            VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
        VkPipelineRasterizationStateCreateInfo raster = {
            VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
        VkPipelineMultisampleStateCreateInfo multisample = {
            VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
        VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
        VkPipelineColorBlendStateCreateInfo blend = {
            VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
            .pAttachments = &write};
        VkPipelineRenderingCreateInfo rendering = {
            VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, .colorAttachmentCount = 1,
            .pColorAttachmentFormats = &format};
        VkGraphicsPipelineCreateInfo pipeline_info = {
            VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering, .stageCount = 3,
            .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
            .pViewportState = &viewports, .pRasterizationState = &raster,
            .pMultisampleState = &multisample, .pColorBlendState = &blend, .layout = layout};
        VkPipeline pipeline;
        CHECK(vkCreateGraphicsPipelines(device, 0, 1, &pipeline_info, 0, &pipeline));
        begin();
        to_general(target, VK_IMAGE_ASPECT_COLOR_BIT);
        VkRenderingAttachmentInfo color = {
            VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = target_view,
            .imageLayout = VK_IMAGE_LAYOUT_GENERAL, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
        VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                .layerCount = 1, .colorAttachmentCount = 1,
                                .pColorAttachments = &color};
        vkCmdBeginRendering(command, &pass);
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        vkCmdDraw(command, 1, 1, 0, 0);
        vkCmdEndRendering(command);
        barrier();
        VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                                  .imageExtent = {SIZE, SIZE, 1}};
        vkCmdCopyImageToBuffer(command, target, VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
        submit();
        int lit = 0;
        for (int i = 0; i < SIZE * SIZE; i++) lit += pixels[i] == UINT32_MAX;
        printf("shader %d: %d of %d pixels\n", shader - 2, lit, SIZE * SIZE);
        wrong += lit != SIZE * SIZE;
    }
    printf("shaders=%d wrong=%d\n", argc - 3, wrong);
    return wrong != 0;
}
