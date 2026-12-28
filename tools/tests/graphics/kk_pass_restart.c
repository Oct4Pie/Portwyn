/* Point-fill draws and conditional multiview clears: both run compute inside a
 * render pass. kk_pass_restart VERT.spv FRAG.spv; exits with the number of
 * wrong cases. */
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
#define SIZE 32
#define LAYERS 4
#define LAYER_BYTES (SIZE * SIZE * 4)

enum { DRAW, INDEXED, INDIRECT, INDEXED_INDIRECT, KINDS };
/* Offsets in the input buffer. */
enum { INDICES = 0, DRAWS = 256, INDEXED_DRAWS = 512, CONDITION = 1024 };

static VkDevice device;
static VkPhysicalDevice physical;
static VkQueue queue;
static VkCommandBuffer command;
static VkImage image;
static VkImageView view;
static VkBuffer input, output;
static uint8_t *input_data, *output_data;
static VkPipelineLayout layout;
static VkShaderModule modules[2];
static PFN_vkCmdBeginConditionalRenderingEXT begin_condition;
static PFN_vkCmdEndConditionalRenderingEXT end_condition;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static VkBuffer buffer(VkDeviceSize size, VkBufferUsageFlags usage, uint8_t **data) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    VkBuffer b;
    CHECK(vkCreateBuffer(device, &info, 0, &b));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, b, &r);
    VkMemoryAllocateInfo allocate = {
        VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
        memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, b, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)data));
    return b;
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

static VkPipeline pipeline(VkPolygonMode mode, uint32_t view_mask) {
    VkPipelineShaderStageCreateInfo stages[2] = {
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT,
         modules[0], "main"},
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT,
         modules[1], "main"}};
    VkPipelineVertexInputStateCreateInfo vertex = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkViewport viewport = {0, 0, SIZE, SIZE, 0, 1};
    VkRect2D area = {{0, 0}, {SIZE, SIZE}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .polygonMode = mode,
        .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &write};
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               .viewMask = view_mask, .colorAttachmentCount = 1,
                                               .pColorAttachmentFormats = &format};
    VkGraphicsPipelineCreateInfo info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering, .stageCount = 2,
        .pStages = stages, .pVertexInputState = &vertex, .pInputAssemblyState = &assembly,
        .pViewportState = &viewports, .pRasterizationState = &raster, .pMultisampleState = &samples,
        .pColorBlendState = &blend, .layout = layout};
    VkPipeline p;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &p));
    return p;
}

static void begin(uint32_t view_mask) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &info));
    VkImageSubresourceRange range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, LAYERS};
    VkImageMemoryBarrier barrier = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0,
                                    VK_ACCESS_MEMORY_WRITE_BIT, VK_IMAGE_LAYOUT_UNDEFINED,
                                    VK_IMAGE_LAYOUT_GENERAL, 0, 0, image, range};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &barrier);
    VkClearColorValue black = {{0}};
    vkCmdClearColorImage(command, image, VK_IMAGE_LAYOUT_GENERAL, &black, 1, &range);
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
    VkRenderingAttachmentInfo color = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_LOAD,
                                       .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
    VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO,
                            .renderArea = {{0, 0}, {SIZE, SIZE}}, .layerCount = 1,
                            .viewMask = view_mask, .colorAttachmentCount = 1,
                            .pColorAttachments = &color};
    vkCmdBeginRendering(command, &pass);
}

static void finish(void) {
    vkCmdEndRendering(command);
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
    VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, LAYERS},
                              .imageExtent = {SIZE, SIZE, 1}};
    vkCmdCopyImageToBuffer(command, image, VK_IMAGE_LAYOUT_GENERAL, output, 1, &copy);
    all.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1,
                         &all, 0, 0, 0, 0);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                           .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &submit, 0));
    CHECK(vkQueueWaitIdle(queue));
}

/* Pixels of this colour in a cell. */
static int count(int layer, int cell, uint32_t color) {
    int n = 0;
    for (int y = 0; y < 8; y++)
        for (int x = 0; x < 8; x++) {
            uint32_t p;
            memcpy(&p, output_data + layer * LAYER_BYTES +
                           ((cell / 4 * 8 + y) * SIZE + cell % 4 * 8 + x) * 4, 4);
            n += p == color;
        }
    return n;
}

static void draw(int kind, uint32_t cell, uint32_t draws) {
    if (kind == DRAW)
        for (uint32_t i = 0; i < draws; i++) vkCmdDraw(command, 3, 1, 0, cell + i);
    else if (kind == INDEXED)
        for (uint32_t i = 0; i < draws; i++) vkCmdDrawIndexed(command, 3, 1, 0, 0, cell + i);
    else if (kind == INDIRECT)
        vkCmdDrawIndirect(command, input, DRAWS + cell * sizeof(VkDrawIndirectCommand), draws,
                          sizeof(VkDrawIndirectCommand));
    else
        vkCmdDrawIndexedIndirect(command, input,
                                 INDEXED_DRAWS + cell * sizeof(VkDrawIndexedIndirectCommand),
                                 draws, sizeof(VkDrawIndexedIndirectCommand));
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
    VkPhysicalDeviceConditionalRenderingFeaturesEXT conditional = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_CONDITIONAL_RENDERING_FEATURES_EXT,
        .conditionalRendering = VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &conditional, .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceVulkan11Features f11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
                                            &f13, .multiview = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.fillModeNonSolid = VK_TRUE, .multiDrawIndirect = VK_TRUE,
                                         .drawIndirectFirstInstance = VK_TRUE};
    const char *extension = VK_EXT_CONDITIONAL_RENDERING_EXTENSION_NAME;
    VkDeviceCreateInfo device_info = {
        VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f11, .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &queue_info, .enabledExtensionCount = 1,
        .ppEnabledExtensionNames = &extension, .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    begin_condition = (PFN_vkCmdBeginConditionalRenderingEXT)vkGetDeviceProcAddr(
        device, "vkCmdBeginConditionalRenderingEXT");
    end_condition = (PFN_vkCmdEndConditionalRenderingEXT)vkGetDeviceProcAddr(
        device, "vkCmdEndConditionalRenderingEXT");

    input = buffer(4096, VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT |
                             VK_BUFFER_USAGE_CONDITIONAL_RENDERING_BIT_EXT, &input_data);
    output = buffer(LAYERS * LAYER_BYTES, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &output_data);
    for (uint32_t i = 0; i < 3; i++) ((uint32_t *)(input_data + INDICES))[i] = i;
    for (uint32_t i = 0; i < 16; i++) {
        ((VkDrawIndirectCommand *)(input_data + DRAWS))[i] = (VkDrawIndirectCommand){3, 1, 0, i};
        ((VkDrawIndexedIndirectCommand *)(input_data + INDEXED_DRAWS))[i] =
            (VkDrawIndexedIndirectCommand){3, 1, 0, 0, i};
    }

    VkImageCreateInfo image_info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0, 0, VK_IMAGE_TYPE_2D, VK_FORMAT_R8G8B8A8_UNORM,
        {SIZE, SIZE, 1}, 1, LAYERS, VK_SAMPLE_COUNT_1_BIT, VK_IMAGE_TILING_OPTIMAL,
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT |
            VK_IMAGE_USAGE_TRANSFER_DST_BIT};
    CHECK(vkCreateImage(device, &image_info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindImageMemory(device, image, memory, 0));
    VkImageViewCreateInfo view_info = {
        VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D_ARRAY, .format = VK_FORMAT_R8G8B8A8_UNORM,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, LAYERS}};
    CHECK(vkCreateImageView(device, &view_info, 0, &view));

    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    modules[0] = load(argv[1]);
    modules[1] = load(argv[2]);
    VkCommandPoolCreateInfo pool_info = {
        VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
        VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));

    int cases = 0, wrong = 0;
    static const uint32_t masks[] = {1, 2, 3, 5, 10};
    static const char *const conditions[] = {"none", "run", "skip", "inverted run",
                                             "inverted skip"};
    for (uint32_t m = 0; m < sizeof(masks) / sizeof(*masks); m++) {
        VkPipeline fill = pipeline(VK_POLYGON_MODE_FILL, masks[m]);
        for (int c = 0; c < 5; c++) {
            const uint32_t value = c == 1 || c == 4;
            memcpy(input_data + CONDITION, &value, sizeof(value));
            begin(masks[m]);
            VkConditionalRenderingBeginInfoEXT condition = {
                VK_STRUCTURE_TYPE_CONDITIONAL_RENDERING_BEGIN_INFO_EXT, 0, input, CONDITION,
                c > 2 ? VK_CONDITIONAL_RENDERING_INVERTED_BIT_EXT : 0};
            if (c) begin_condition(command, &condition);
            VkClearAttachment clear = {VK_IMAGE_ASPECT_COLOR_BIT, 0, {.color = {{1, 0, 0, 1}}}};
            VkClearRect rect = {{{0, 0}, {8, 8}}, 0, 1};
            vkCmdClearAttachments(command, 1, &clear, 1, &rect);
            if (c) end_condition(command);
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, fill);
            vkCmdDraw(command, 3, 1, 0, 5);
            finish();
            const int cleared = c == 2 || c == 4 ? 0 : 64;
            int bad = 0;
            for (int l = 0; l < LAYERS; l++) {
                const int in = masks[m] >> l & 1;
                bad |= (count(l, 0, 0xff0000ff) != (in ? cleared : 0) ||
                        (count(l, 5, 0xffffffff) > 0) != in)
                       << l;
            }
            cases++;
            if (bad) {
                wrong++;
                printf("clear: views 0x%x condition %s: wrong layers 0x%x\n", masks[m],
                       conditions[c], bad);
            }
        }
    }
    printf("clear cases=%d wrong=%d\n", cases, wrong);
    fflush(stdout);

    VkPipeline fill = pipeline(VK_POLYGON_MODE_FILL, 0);
    VkPipeline point = pipeline(VK_POLYGON_MODE_POINT, 0);
    for (int kind = 0; kind < KINDS; kind++)
        for (uint32_t draws = 1; draws <= 3; draws++)
            for (int first = 0; first < 2; first++) {
                /* Cell 0 and 15 are filled, the points go to cells 4 and up. */
                begin(0);
                vkCmdBindIndexBuffer(command, input, INDICES, VK_INDEX_TYPE_UINT32);
                vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, fill);
                if (!first) vkCmdDraw(command, 3, 1, 0, 0);
                vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, point);
                draw(kind, 4, draws);
                vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, fill);
                vkCmdDraw(command, 3, 1, 0, 15);
                finish();
                const int filled = count(0, 15, 0xffffffff);
                int bad = filled < 15 || count(0, 0, 0xffffffff) != (first ? 0 : filled);
                for (uint32_t i = 0; i < 4; i++)
                    bad |= count(0, 4 + i, 0xffffffff) != (i < draws ? 3 : 0);
                cases++;
                if (bad) {
                    wrong++;
                    printf("points: kind %d draws %u first %d: filled %d, points %d %d %d\n", kind,
                           draws, first, filled, count(0, 4, 0xffffffff), count(0, 5, 0xffffffff),
                           count(0, 6, 0xffffffff));
                }
            }
    printf("cases=%d wrong=%d\n", cases, wrong);
    return wrong > 200 ? 200 : wrong;
}
