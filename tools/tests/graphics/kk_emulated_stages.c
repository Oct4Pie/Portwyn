/* Geometry and tessellation stages that Metal doesn't have.
 * kk_emulated_stages flat FOLDER: flat inputs come from the first or the last
 * vertex of each primitive a geometry shader writes.
 * kk_emulated_stages index FOLDER: an index past the bound range reads 0, or the
 * primitive is dropped. The range ends before other indices in the same memory.
 * kk_emulated_stages count FOLDER: draws past a draw count do nothing. The one here
 * is larger than the driver's heap, which the driver reports when it is worked on.
 * kk_emulated_stages split FOLDER: indirect draws share a render pass. Needs
 * PORTWYN_KK_ENCODER_STATS=2; the driver prints its counters after 5 seconds.
 * kk_emulated_stages library FOLDER: a pipeline keeps the colour attachment that
 * only the last link step names. Needs PORTWYN_KK_GPL=1.
 * kk_emulated_stages clip FOLDER: a geometry shader's depth with both clip ranges,
 * with the dynamic states Zink uses and no flat input. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(255);                                                                             \
        }                                                                                          \
    } while (0)
#define W 64
#define H 8
#define CELLS 16
#define RANGE 4
#define INDEX_OFFSET 1024
#define DRAW_OFFSET 2048
#define PIXEL_OFFSET 4096
#define COUNT_OFFSET 1536

static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandBuffer command;
static VkPipelineLayout layout;
static VkBuffer all_buffer, index_buffer[2];
static uint8_t *data;
static VkImage image;
static VkImageView view;
static const char *folder;
static PFN_vkCmdSetProvokingVertexModeEXT set_provoking;
static PFN_vkCmdSetDepthClipNegativeOneToOneEXT set_clip;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static VkPipelineShaderStageCreateInfo stage(VkShaderStageFlagBits bit, const char *name,
                                             const VkSpecializationInfo *special) {
    static uint32_t code[8192];
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s.spv", folder, name);
    FILE *f = fopen(path, "rb");
    if (!f) exit(255);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return (VkPipelineShaderStageCreateInfo){VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                                             0, 0, bit, module, "main", special};
}

static VkBuffer buffer_at(VkDeviceMemory *memory, VkDeviceSize offset, VkDeviceSize size,
                          VkBufferUsageFlags usage) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    if (!*memory) {
        VkMemoryAllocateInfo allocate = {
            VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
            memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                              VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
        CHECK(vkAllocateMemory(device, &allocate, 0, memory));
    }
    CHECK(vkBindBufferMemory(device, buffer, *memory, offset));
    return buffer;
}

static void setup(int library, int clip) {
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
    VkPhysicalDeviceDepthClipControlFeaturesEXT depth_clip = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT, 0, VK_TRUE};
    VkPhysicalDeviceExtendedDynamicState3FeaturesEXT dynamic = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT,
        clip ? &depth_clip : 0, .extendedDynamicState3ProvokingVertexMode = VK_TRUE,
        .extendedDynamicState3DepthClipNegativeOneToOne = clip};
    VkPhysicalDeviceProvokingVertexFeaturesEXT provoking = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROVOKING_VERTEX_FEATURES_EXT, &dynamic, VK_TRUE};
    VkPhysicalDeviceRobustness2FeaturesEXT robust = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT, &provoking,
        .robustBufferAccess2 = VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &robust, .drawIndirectCount = VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &f12, .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.robustBufferAccess = VK_TRUE, .geometryShader = VK_TRUE,
                                         .tessellationShader = VK_TRUE,
                                         .multiDrawIndirect = VK_TRUE};
    const char *extensions[] = {"VK_EXT_provoking_vertex", "VK_EXT_robustness2",
                                "VK_EXT_extended_dynamic_state3",
                                clip ? "VK_EXT_depth_clip_control" : "VK_KHR_pipeline_library",
                                "VK_EXT_graphics_pipeline_library"};
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT libraries = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT, &f13, VK_TRUE};
    VkDeviceCreateInfo device_info = {
        VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, library ? (void *)&libraries : &f13,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
        .enabledExtensionCount = library ? 5 : 3 + clip,
        .ppEnabledExtensionNames = extensions, .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    set_provoking = (PFN_vkCmdSetProvokingVertexModeEXT)vkGetDeviceProcAddr(
        device, "vkCmdSetProvokingVertexModeEXT");
    set_clip = (PFN_vkCmdSetDepthClipNegativeOneToOneEXT)vkGetDeviceProcAddr(
        device, "vkCmdSetDepthClipNegativeOneToOneEXT");

    VkImageCreateInfo image_info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM, .extent = {W, H, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    CHECK(vkCreateImage(device, &image_info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory image_memory, memory = 0;
    CHECK(vkAllocateMemory(device, &allocate, 0, &image_memory));
    CHECK(vkBindImageMemory(device, image, image_memory, 0));
    VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
                                       .viewType = VK_IMAGE_VIEW_TYPE_2D,
                                       .format = VK_FORMAT_R8G8B8A8_UNORM,
                                       .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    CHECK(vkCreateImageView(device, &view_info, 0, &view));

    all_buffer = buffer_at(&memory, 0, 16384, VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                                                  VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT |
                                                  VK_BUFFER_USAGE_INDEX_BUFFER_BIT);
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&data));
    for (int wide = 0; wide < 2; wide++)
        index_buffer[wide] = buffer_at(&memory, INDEX_OFFSET, RANGE * (wide ? 4 : 2),
                                       VK_BUFFER_USAGE_INDEX_BUFFER_BIT);

    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkCommandPoolCreateInfo pool_info = {
        VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
        VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

static VkPipeline pipeline(const VkPipelineShaderStageCreateInfo *stages, uint32_t count,
                           VkPrimitiveTopology topology, uint32_t patch,
                           VkProvokingVertexModeEXT mode, int dynamic, int library) {
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, .topology = topology,
        .primitiveRestartEnable = topology == VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP};
    VkPipelineTessellationStateCreateInfo tess = {
        VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO, .patchControlPoints = patch};
    VkViewport viewport = {0, 0, W, H, 0, 1};
    VkRect2D area = {{0, 0}, {W, H}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
    VkPipelineRasterizationProvokingVertexStateCreateInfoEXT provoking = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_PROVOKING_VERTEX_STATE_CREATE_INFO_EXT, 0,
        dynamic ? VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT : mode};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, &provoking, .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &write};
    VkDynamicState states[] = {VK_DYNAMIC_STATE_PROVOKING_VERTEX_MODE_EXT,
                               VK_DYNAMIC_STATE_DEPTH_CLIP_NEGATIVE_ONE_TO_ONE_EXT};
    VkPipelineDynamicStateCreateInfo dynamics = {
        VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, .dynamicStateCount = dynamic,
        .pDynamicStates = states};
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               .colorAttachmentCount = 1,
                                               .pColorAttachmentFormats = &format};
    VkGraphicsPipelineCreateInfo info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &rendering, .stageCount = count,
        .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pTessellationState = &tess, .pViewportState = &viewports, .pRasterizationState = &raster,
        .pMultisampleState = &samples, .pColorBlendState = &blend, .pDynamicState = &dynamics,
        .layout = layout};
    VkPipeline result;
    if (library) {
        VkPipelineRenderingCreateInfo no_formats = {
            VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
        VkGraphicsPipelineLibraryCreateInfoEXT part = {
            VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_LIBRARY_CREATE_INFO_EXT, &no_formats,
            VK_GRAPHICS_PIPELINE_LIBRARY_VERTEX_INPUT_INTERFACE_BIT_EXT |
                VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT |
                VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_SHADER_BIT_EXT};
        info.pNext = &part;
        info.flags = VK_PIPELINE_CREATE_LIBRARY_BIT_KHR;
        info.pColorBlendState = 0;
        VkPipeline shaders;
        CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &shaders));
        VkPipelineLibraryCreateInfoKHR link = {VK_STRUCTURE_TYPE_PIPELINE_LIBRARY_CREATE_INFO_KHR,
                                               &rendering, 1, &shaders};
        part.pNext = &link;
        part.flags = VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_OUTPUT_INTERFACE_BIT_EXT;
        info = (VkGraphicsPipelineCreateInfo){
            VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &part, .pMultisampleState = &samples,
            .pColorBlendState = &blend, .layout = layout};
        CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &result));
        return result;
    }
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &result));
    return result;
}

static void begin(VkPipeline p) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &info));
    VkImageMemoryBarrier barrier = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &barrier);
    VkRenderingAttachmentInfo color = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
    VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, {W, H}},
                            .layerCount = 1, .colorAttachmentCount = 1,
                            .pColorAttachments = &color};
    vkCmdBeginRendering(command, &pass);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, p);
}

static const uint8_t *end(void) {
    vkCmdEndRendering(command);
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
    VkBufferImageCopy copy = {.bufferOffset = PIXEL_OFFSET,
                              .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                              .imageExtent = {W, H, 1}};
    vkCmdCopyImageToBuffer(command, image, VK_IMAGE_LAYOUT_GENERAL, all_buffer, 1, &copy);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                           .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &submit, 0));
    CHECK(vkQueueWaitIdle(queue));
    return data + PIXEL_OFFSET;
}

static int flat_inputs(int *cases) {
    int wrong = 0;
    for (int test = 0; test < 2 * 3 * 4; test++) {
        const int lines = test & 1, last = test >> 1 & 1, dynamic = test >> 2 & 1, kind = test / 8;
        const VkSpecializationMapEntry entry = {0, 0, 4};
        const VkSpecializationInfo special = {1, &entry, 4, &kind};
        const VkProvokingVertexModeEXT mode = last ? VK_PROVOKING_VERTEX_MODE_LAST_VERTEX_EXT
                                                   : VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT;
        VkPipelineShaderStageCreateInfo stages[] = {
            stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0),
            stage(VK_SHADER_STAGE_GEOMETRY_BIT, lines ? "strip_lines" : "strip", &special),
            stage(VK_SHADER_STAGE_FRAGMENT_BIT, lines ? "flat_lines" : "flat", 0)};
        VkPipeline p = pipeline(stages, 3, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1, mode, dynamic, 0);
        begin(p);
        if (dynamic) set_provoking(command, mode);
        vkCmdDraw(command, 1, 1, 0, 0);
        const uint8_t *pixels = end();
        int count[3] = {0};
        for (int i = 0; i < W * H; i++)
            for (int c = 0; c < 3; c++) count[c] += pixels[i * 4 + c] > 128;
        const int good = count[last ? 2 : 1], bad = count[0] + count[last ? 1 : 2];
        (*cases)++;
        if (bad || !good) {
            wrong++;
            printf("flat %s kind=%d %s%s: neither=%d first=%d last=%d\n", lines ? "lines" : "strip",
                   kind, dynamic ? "dynamic " : "", last ? "last" : "first", count[0], count[1],
                   count[2]);
        }
    }
    return wrong;
}

static uint32_t cells(const uint8_t *pixels) {
    uint32_t seen = 0;
    for (int c = 0; c < CELLS; c++)
        if (pixels[(H / 2 * W + c * (W / CELLS) + 2) * 4]) seen |= 1u << c;
    return seen;
}

static int index_range(int *cases) {
    static const struct {
        const char *name;
        VkPrimitiveTopology topology;
        int vertices;
    } shapes[] = {{"points", VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1},
                  {"triangles", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 3},
                  {"patch1", VK_PRIMITIVE_TOPOLOGY_PATCH_LIST, 1},
                  {"patch2", VK_PRIMITIVE_TOPOLOGY_PATCH_LIST, 2}};
    static const uint32_t draws[][2] = {{4, 0}, {3, 1}, {6, 0}, {6, 1}, {6, 3}, {6, 4}, {6, 40}};
    int wrong = 0;
    for (int s = 0; s < 4; s++) {
        const int n = shapes[s].vertices, patches = s >= 2;
        const VkSpecializationMapEntry entry = {0, 0, 4};
        const VkSpecializationInfo special = {1, &entry, 4, &n};
        VkPipelineShaderStageCreateInfo stages[4] = {stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0)};
        int count = 1;
        if (patches) {
            stages[count++] = stage(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, "tesc", &special);
            stages[count++] = stage(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, "tese", 0);
        } else {
            stages[count++] =
                stage(VK_SHADER_STAGE_GEOMETRY_BIT, n == 3 ? "triangles" : "points", 0);
        }
        stages[count++] = stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag", 0);
        VkPipeline p = pipeline(stages, count, shapes[s].topology, n,
                                VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT, 0, 0);
        for (int test = 0; test < 7 * 4; test++) {
            const int wide = test & 1, indirect = test >> 1 & 1;
            const uint32_t total = draws[test / 4][0], first = draws[test / 4][1];
            for (int i = 0; i < 64; i++) {
                const uint32_t value = i < RANGE ? 1 + i : 9 + i % 6;
                if (wide)
                    ((uint32_t *)(data + INDEX_OFFSET))[i] = value;
                else
                    ((uint16_t *)(data + INDEX_OFFSET))[i] = value;
            }
            /* The first indirect draw is empty. */
            const VkDrawIndexedIndirectCommand buffer_draws[2] = {{0}, {total, 1, first, 0, 0}};
            memcpy(data + DRAW_OFFSET, buffer_draws, sizeof(buffer_draws));
            begin(p);
            vkCmdBindIndexBuffer(command, index_buffer[wide], 0,
                                 wide ? VK_INDEX_TYPE_UINT32 : VK_INDEX_TYPE_UINT16);
            if (indirect)
                vkCmdDrawIndexedIndirect(command, all_buffer, DRAW_OFFSET, 2,
                                         sizeof(buffer_draws[0]));
            else
                vkCmdDrawIndexed(command, total, 1, first, 0, 0);
            const uint32_t seen = cells(end());
            uint32_t exact = 0, whole = 0;
            for (uint32_t i = 0; i + n <= total; i += n) {
                uint32_t expected = 0;
                for (int v = patches ? n - 1 : 0; v < n; v++)
                    expected |= 1u << (first + i + v < RANGE ? 1 + first + i + v : 0);
                exact |= expected;
                if (first + i + n <= RANGE) whole |= expected;
            }
            (*cases)++;
            if (seen != exact && !(indirect && seen == whole)) {
                wrong++;
                printf("index %s %s-bit %s count=%u first=%u: cells %04x, expected %04x\n",
                       shapes[s].name, wide ? "32" : "16", indirect ? "indirect" : "direct", total,
                       first, seen, exact);
            }
        }
    }
    return wrong;
}

static int draw_count(int *cases) {
    VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, "triangles", 0),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag", 0)};
    VkPipeline p = pipeline(stages, 3, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 1,
                            VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT, 0, 0);
    static const uint32_t indices[] = {1, 2, 3};
    memcpy(data + INDEX_OFFSET, indices, sizeof(indices));
    VkDrawIndexedIndirectCommand *draws = (void *)(data + DRAW_OFFSET);
    draws[0] = (VkDrawIndexedIndirectCommand){3, 1, 0, 0, 0};
    draws[1] = (VkDrawIndexedIndirectCommand){1 << 28, 1, 0, 0, 0};
    *(uint32_t *)(data + COUNT_OFFSET) = 1;
    begin(p);
    vkCmdBindIndexBuffer(command, all_buffer, INDEX_OFFSET, VK_INDEX_TYPE_UINT32);
    vkCmdDrawIndexedIndirectCount(command, all_buffer, DRAW_OFFSET, all_buffer, COUNT_OFFSET, 2,
                                  sizeof(draws[0]));
    const uint32_t seen = cells(end());
    vkResetCommandBuffer(command, 0); /* the driver reports here */
    *cases = 1;
    if (seen != 0x000e) printf("count: cells %04x, expected 000e\n", seen);
    return seen != 0x000e;
}

static int render_passes(int *cases) {
    VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, "points", 0),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag", 0)};
    VkPipeline p = pipeline(stages, 3, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1,
                            VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT, 0, 0);
    VkDrawIndirectCommand *draws = (void *)(data + DRAW_OFFSET);
    for (uint32_t i = 0; i < 8; i++) draws[i] = (VkDrawIndirectCommand){1, 1, i, 0};
    uint32_t seen = 0;
    for (int frame = 0; frame < 2; frame++) {
        begin(p);
        for (uint32_t i = 0; i < 8; i++)
            vkCmdDrawIndirect(command, all_buffer, DRAW_OFFSET + i * sizeof(draws[0]), 1, 0);
        seen = cells(end());
        if (!frame) sleep(6);
    }
    *cases = 1;
    if (seen != 0x00ff) printf("split: cells %04x, expected 00ff\n", seen);
    return seen != 0x00ff;
}

static int linked_attachment(int *cases) {
    VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, "points", 0),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag", 0)};
    int drawn[2];
    for (int library = 0; library < 2; library++) {
        begin(pipeline(stages, 3, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1,
                       VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT, 0, library));
        vkCmdDraw(command, CELLS, 1, 0, 0);
        const uint8_t *pixels = end();
        drawn[library] = 0;
        for (int i = 0; i < W * H; i++) drawn[library] += pixels[i * 4] != 0;
    }
    *cases = 1;
    const int wrong = drawn[0] != W * H || drawn[1] != drawn[0];
    if (wrong) printf("library: %d pixels, without a library %d\n", drawn[1], drawn[0]);
    return wrong;
}

static int clip_depth(int *cases) {
    int wrong = 0;
    VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert", 0),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, "clip_geom", 0),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT, "clip_frag", 0)};
    VkPipeline p = pipeline(stages, 3, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1,
                            VK_PROVOKING_VERTEX_MODE_LAST_VERTEX_EXT, 2, 0);
    for (int negative = 0; negative < 2; negative++) {
        begin(p);
        set_provoking(command, VK_PROVOKING_VERTEX_MODE_LAST_VERTEX_EXT);
        set_clip(command, negative);
        vkCmdDraw(command, 1, 1, 0, 0);
        const uint8_t *pixels = end();
        int bad = 0;
        for (int i = 0; i < W * H; i++) {
            const float x = (i % W + 0.5f) / W, depth = negative ? x : 2 * x - 1;
            const int drawn = pixels[i * 4 + 1] > 128;
            bad += drawn != (depth >= 0) || (drawn && abs(pixels[i * 4] - (int)(depth * 255)) > 2);
        }
        (*cases)++;
        if (bad) {
            wrong++;
            printf("clip from %d: %d pixels\n", -negative, bad);
        }
    }
    return wrong;
}

int main(int argc, char **argv) {
    if (argc != 3) return 255;
    folder = argv[2];
    const int library = !strcmp(argv[1], "library");
    const int clip = !strcmp(argv[1], "clip");
    setup(library, clip);
    int cases = 0;
    int wrong;
    if (library)
        wrong = linked_attachment(&cases);
    else if (clip)
        wrong = clip_depth(&cases);
    else if (!strcmp(argv[1], "flat"))
        wrong = flat_inputs(&cases);
    else if (!strcmp(argv[1], "count"))
        wrong = draw_count(&cases);
    else if (!strcmp(argv[1], "split"))
        wrong = render_passes(&cases);
    else
        wrong = index_range(&cases);
    printf("%s cases=%d wrong=%d\n", argv[1], cases, wrong);
    return wrong != 0;
}
