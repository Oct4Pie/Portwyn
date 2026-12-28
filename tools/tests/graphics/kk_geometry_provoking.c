/* Geometry shader outputs that come from the provoking vertex.
 * kk_geometry_provoking draw FOLDER FILE: draws every case, writes the images to FILE and
 * prints a line for each. Runs on any Vulkan driver.
 * kk_geometry_provoking time FOLDER: 200 draws of 256 points, 4 vertices each. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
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
#define W 64
#define LAYERS 4
#define BYTES (W * W * 4 * LAYERS)
#define LAST VK_PROVOKING_VERTEX_MODE_LAST_VERTEX_EXT
#define FIRST VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT

static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandBuffer command;
static VkPipelineLayout layout;
static VkImage image;
static VkImageView view;
static VkBuffer buffer;
static uint8_t *data;
static const char *folder;
static PFN_vkCmdSetProvokingVertexModeEXT set_provoking;
static PFN_vkCmdSetDepthClipNegativeOneToOneEXT set_clip;

static VkDeviceMemory memory(VkMemoryRequirements r, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    uint32_t i = 0;
    while (i < p.memoryTypeCount &&
           (!(r.memoryTypeBits >> i & 1) || (p.memoryTypes[i].propertyFlags & flags) != flags))
        i++;
    VkMemoryAllocateFlagsInfo address = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, 0,
                                         VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &address, r.size, i};
    VkDeviceMemory result;
    CHECK(vkAllocateMemory(device, &info, 0, &result));
    return result;
}

static VkPipelineShaderStageCreateInfo stage(VkShaderStageFlagBits bit, const char *name) {
    static uint32_t code[16384];
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s.spv", folder, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        printf("no %s\n", path);
        exit(255);
    }
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return (VkPipelineShaderStageCreateInfo){VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                                             0, 0, bit, module, "main", 0};
}

static void setup(void) {
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    VkPhysicalDeviceProperties properties;
    vkGetPhysicalDeviceProperties(physical, &properties);
    fprintf(stderr, "device %s\n", properties.deviceName);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceDepthClipControlFeaturesEXT depth_clip = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT, 0, VK_TRUE};
    VkPhysicalDeviceExtendedDynamicState3FeaturesEXT dynamic = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT, &depth_clip,
        .extendedDynamicState3ProvokingVertexMode = VK_TRUE,
        .extendedDynamicState3DepthClipNegativeOneToOne = VK_TRUE};
    VkPhysicalDeviceProvokingVertexFeaturesEXT provoking = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROVOKING_VERTEX_FEATURES_EXT, &dynamic, VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &provoking, .hostQueryReset = VK_TRUE,
                                            .bufferDeviceAddress = VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &f12, .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.geometryShader = VK_TRUE, .multiViewport = VK_TRUE,
                                         .shaderTessellationAndGeometryPointSize = VK_TRUE,
                                         .pipelineStatisticsQuery = VK_TRUE};
    const char *extensions[] = {"VK_EXT_provoking_vertex", "VK_EXT_extended_dynamic_state3",
                                "VK_EXT_depth_clip_control"};
    VkDeviceCreateInfo device_info = {
        VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13, .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &queue_info, .enabledExtensionCount = 3,
        .ppEnabledExtensionNames = extensions, .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    set_provoking = (PFN_vkCmdSetProvokingVertexModeEXT)vkGetDeviceProcAddr(
        device, "vkCmdSetProvokingVertexModeEXT");
    set_clip = (PFN_vkCmdSetDepthClipNegativeOneToOneEXT)vkGetDeviceProcAddr(
        device, "vkCmdSetDepthClipNegativeOneToOneEXT");

    VkImageCreateInfo image_info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM, .extent = {W, W, 1}, .mipLevels = 1,
        .arrayLayers = LAYERS, .samples = VK_SAMPLE_COUNT_1_BIT,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    CHECK(vkCreateImage(device, &image_info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    CHECK(vkBindImageMemory(device, image, memory(r, 0), 0));
    VkImageViewCreateInfo view_info = {
        VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D_ARRAY, .format = VK_FORMAT_R8G8B8A8_UNORM,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, LAYERS}};
    CHECK(vkCreateImageView(device, &view_info, 0, &view));
    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = BYTES + 64 + 512 * 4,
                                      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                                               VK_BUFFER_USAGE_INDEX_BUFFER_BIT |
                                               VK_BUFFER_USAGE_VERTEX_BUFFER_BIT |
                                               VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                                               VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT};
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    vkGetBufferMemoryRequirements(device, buffer, &r);
    VkDeviceMemory host = memory(r, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                        VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    CHECK(vkBindBufferMemory(device, buffer, host, 0));
    CHECK(vkMapMemory(device, host, 0, VK_WHOLE_SIZE, 0, (void **)&data));
    for (int32_t i = 0; i < 512; i++) memcpy(data + BYTES + 64 + i * 4, &i, 4);

    VkPushConstantRange push = {VK_SHADER_STAGE_GEOMETRY_BIT, 0, 16};
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .pushConstantRangeCount = 1,
                                              .pPushConstantRanges = &push};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
                                         VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

static VkPipeline pipeline(const char *geometry, const char *fragment, VkPrimitiveTopology topology,
                           VkProvokingVertexModeEXT mode, int dynamic, VkCullModeFlags cull) {
    VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert"), stage(VK_SHADER_STAGE_GEOMETRY_BIT, geometry),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT, fragment)};
    VkVertexInputBindingDescription binding = {0, 4, VK_VERTEX_INPUT_RATE_VERTEX};
    VkVertexInputAttributeDescription attribute = {0, 0, VK_FORMAT_R32_SINT, 0};
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO, .vertexBindingDescriptionCount = 1,
        .pVertexBindingDescriptions = &binding, .vertexAttributeDescriptionCount = 1,
        .pVertexAttributeDescriptions = &attribute};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, .topology = topology,
        .primitiveRestartEnable =
            topology == VK_PRIMITIVE_TOPOLOGY_LINE_STRIP ||
            topology == VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP ||
            topology == VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN ||
            topology == VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY ||
            topology == VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY};
    VkViewport viewport[LAYERS];
    VkRect2D area[LAYERS];
    for (int i = 0; i < LAYERS; i++) {
        viewport[i] = (VkViewport){i * 7, i * 5, W, W, 0, 1};
        area[i] = (VkRect2D){{0, 0}, {W, W}};
    }
    VkPipelineViewportDepthClipControlCreateInfoEXT clip = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_DEPTH_CLIP_CONTROL_CREATE_INFO_EXT, 0, !dynamic};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, &clip, 0, LAYERS, viewport, LAYERS,
        area};
    VkPipelineRasterizationProvokingVertexStateCreateInfoEXT provoking = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_PROVOKING_VERTEX_STATE_CREATE_INFO_EXT, 0,
        dynamic ? FIRST : mode};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, &provoking, .cullMode = cull,
        .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &write};
    VkDynamicState states[] = {VK_DYNAMIC_STATE_PROVOKING_VERTEX_MODE_EXT,
                               VK_DYNAMIC_STATE_DEPTH_CLIP_NEGATIVE_ONE_TO_ONE_EXT,
                               VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY};
    VkPipelineDynamicStateCreateInfo dynamics = {
        VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
        .dynamicStateCount = dynamic ? 3 : 0, .pDynamicStates = states};
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               .colorAttachmentCount = 1,
                                               .pColorAttachmentFormats = &format};
    VkGraphicsPipelineCreateInfo info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &rendering, .stageCount = 3,
        .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pViewportState = &viewports, .pRasterizationState = &raster, .pMultisampleState = &samples,
        .pColorBlendState = &blend, .pDynamicState = &dynamics, .layout = layout};
    VkPipeline result;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &result));
    return result;
}

static void begin(VkPipeline p, int dynamic, VkPrimitiveTopology topology) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &info));
    VkImageMemoryBarrier barrier = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, LAYERS}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &barrier);
    VkRenderingAttachmentInfo color = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
    VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = {{0, 0}, {W, W}},
                            .layerCount = LAYERS, .colorAttachmentCount = 1,
                            .pColorAttachments = &color};
    vkCmdBeginRendering(command, &pass);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, p);
    vkCmdBindVertexBuffers(command, 0, 1, &buffer, &(VkDeviceSize){BYTES + 64});
    if (dynamic) {
        set_clip(command, VK_TRUE);
        vkCmdSetPrimitiveTopology(command, topology);
    }
}

static void end(void) {
    vkCmdEndRendering(command);
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
    VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, LAYERS},
                              .imageExtent = {W, W, 1}};
    vkCmdCopyImageToBuffer(command, image, VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                           .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &submit, 0));
    CHECK(vkQueueWaitIdle(queue));
}

static int draw(const char *path) {
    static const struct {
        const char *name, *shader;
        VkPrimitiveTopology topology;
        int first, next;
    } inputs[] = {{"points", "points", VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 1, 1},
                  {"lines", "lines", VK_PRIMITIVE_TOPOLOGY_LINE_LIST, 2, 2},
                  {"triangles", "triangles", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 3, 3},
                  {"lines_adjacency", "lines_adjacency",
                   VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY, 4, 4},
                  {"triangles_adjacency", "triangles_adjacency",
                   VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST_WITH_ADJACENCY, 6, 6},
                  {"line_strip", "lines", VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 2, 1},
                  {"triangle_strip", "triangles", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 3, 1},
                  {"triangle_fan", "triangles", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN, 3, 1},
                  {"line_strip_adjacency", "lines_adjacency",
                   VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY, 4, 1},
                  {"triangle_strip_adjacency", "triangles_adjacency",
                   VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY, 6, 2},
                  /* Indexed, with a restart. */
                  {"line_strips", "lines", VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 0, 0},
                  {"triangle_strips", "triangles", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 0, 0}};
    static const uint16_t indices[] = {0, 1, 2, 3, 4, 5, 0xffff, 7, 8, 9, 10};
    memcpy(data + BYTES, indices, sizeof(indices));
    VkBufferDeviceAddressInfo address = {VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, 0, buffer};
    const uint64_t root[2] = {0, vkGetBufferDeviceAddress(device, &address) + BYTES + 64};
    static const char *outputs[] = {"points", "line_strip", "triangle_strip"};
    static const char *kinds[] = {"plain", "runs", "layer", "viewport", "primitive", "position",
                                  "root", "cascade"};
    static const char *fragments[] = {"flat", "flat", "layer", "flat", "primitive", "position",
                                      "flat", "flat"};
    static const char *modes[] = {"first", "last", "dynamic_first", "dynamic_last", "switched"};
    const int primitives = 6;
    FILE *file = fopen(path, "wb");
    if (!file) return 255;
    for (int i = 0; i < 12; i++)
        for (int o = 0; o < 3; o++)
            for (int k = 0; k < 8; k++)
                for (int m = 0; m < 5; m++) {
                    char geometry[64], fragment[32];
                    snprintf(geometry, sizeof(geometry), "%s-%s-%s", inputs[i].shader, outputs[o],
                             kinds[k]);
                    snprintf(fragment, sizeof(fragment), "frag_%s", fragments[k]);
                    const int dynamic = m > 1;
                    VkPipeline p = pipeline(geometry, fragment, inputs[i].topology,
                                            m == 1 ? LAST : FIRST, dynamic,
                                            o == 2 && k == 1 ? VK_CULL_MODE_BACK_BIT : 0);
                    begin(p, dynamic, inputs[i].topology);
                    if (!inputs[i].first)
                        vkCmdBindIndexBuffer(command, buffer, BYTES, VK_INDEX_TYPE_UINT16);
                    vkCmdPushConstants(command, layout, VK_SHADER_STAGE_GEOMETRY_BIT, 0, 16, root);
                    const int half = inputs[i].first + inputs[i].next * (primitives / 2 - 1);
                    for (int part = 0; part < 2; part++) {
                        if (dynamic)
                            set_provoking(command, m == 3 || (m == 4 && part) ? LAST : FIRST);
                        if (inputs[i].first)
                            vkCmdDraw(command, half, 1, part * 40, 0);
                        else
                            vkCmdDrawIndexed(command, 11, 1, 0, part * 40, 0);
                    }
                    end();
                    fwrite(data, 1, BYTES, file);
                    printf("%s-%s-%s-%s\n", inputs[i].name, outputs[o], kinds[k], modes[m]);
                    vkDestroyPipeline(device, p, 0);
                }
    return fclose(file);
}

/* The second of three draws in a pass is counted. */
static int count(const char *path) {
    VkQueryPool pool;
    VkQueryPoolCreateInfo info = {
        VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_PIPELINE_STATISTICS,
        .queryCount = 1,
        .pipelineStatistics = VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_VERTICES_BIT |
                              VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_INVOCATIONS_BIT |
                              VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_PRIMITIVES_BIT};
    CHECK(vkCreateQueryPool(device, &info, 0, &pool));
    FILE *file = fopen(path, "wb");
    if (!file) return 255;
    static const char *shaders[] = {"triangles-triangle_strip-plain", "triangles-triangle_strip-runs"};
    for (int k = 0; k < 2; k++) {
        VkPipeline p = pipeline(shaders[k], "frag_flat", VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, LAST, 0, 0);
        vkResetQueryPool(device, pool, 0, 1);
        begin(p, 0, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST);
        for (int part = 0; part < 3; part++) {
            if (part == 1) vkCmdBeginQuery(command, pool, 0, 0);
            vkCmdDraw(command, 9, 1, part * 40, 0);
            if (part == 1) vkCmdEndQuery(command, pool, 0);
        }
        end();
        fwrite(data, 1, BYTES, file);
        uint64_t values[3];
        CHECK(vkGetQueryPoolResults(device, pool, 0, 1, sizeof(values), values, sizeof(values),
                                    VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
        printf("%llu %llu %llu\n", values[0], values[1], values[2]);
        vkDestroyPipeline(device, p, 0);
    }
    vkDestroyQueryPool(device, pool, 0);
    return fclose(file);
}

static int timing(void) {
    for (int t = 0; t < 6; t++) {
        const int m = t & 1;
        static const char *shaders[] = {"time", "time_runs", "time_cascade"};
        VkPipeline p = pipeline(shaders[t / 2], "frag_flat", VK_PRIMITIVE_TOPOLOGY_POINT_LIST, FIRST, 1, 0);
        double best = 1e9;
        for (int run = 0; run < 20; run++) {
            begin(p, 1, VK_PRIMITIVE_TOPOLOGY_POINT_LIST);
            set_provoking(command, m ? LAST : FIRST);
            for (int i = 0; i < 200; i++) vkCmdDraw(command, 256, 1, i, 0);
            struct timespec a, b;
            clock_gettime(CLOCK_MONOTONIC, &a);
            end();
            clock_gettime(CLOCK_MONOTONIC, &b);
            double ms = (b.tv_sec - a.tv_sec) * 1e3 + (b.tv_nsec - a.tv_nsec) / 1e6;
            if (ms < best) best = ms;
        }
        printf("%s %s %.2f ms\n", shaders[t / 2], m ? "last" : "first", best);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) return 255;
    folder = argv[2];
    setup();
    if (!strcmp(argv[1], "time")) return timing();
    return !strcmp(argv[1], "count") ? count(argv[3]) : draw(argv[3]);
}
