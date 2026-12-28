/* Occlusion results of queries whose render pass the driver splits.
 * kk_occlusion_split SHADER_DIR prints one line per case and exits with the number of wrong ones.
 * Every visible draw covers the 64x64 target once, so counts are exact. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define ARRAY(a) (sizeof(a) / sizeof((a)[0]))
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(100);                                                                             \
        }                                                                                          \
    } while (0)
#define SIZE 64
#define SAMPLES (SIZE * SIZE)

enum split {
    NONE,
    LOCATIONS,
    BARRIER,
    GEOMETRY,
    TESSELLATION,
    FEEDBACK,
    FAN,
    INDEX8,
    UNALIGNED,
    CLEAR,
    SPLITS
};
static const char *split_name[] = {"direct draw",
                                   "attachment locations",
                                   "barrier",
                                   "geometry shader",
                                   "tessellation",
                                   "transform feedback",
                                   "indirect fan",
                                   "8-bit indirect indices",
                                   "unaligned indirect indices",
                                   "clear inside the query"};

static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandPool command_pool;
static VkPipelineLayout layout;
static VkImageView views[2];
static VkImage images[2];
static VkPipeline pipelines[SPLITS];
static VkBuffer buffer;
static VkQueryPool pool;
static PFN_vkCmdSetRenderingAttachmentLocationsKHR set_locations;
static PFN_vkCmdBindTransformFeedbackBuffersEXT bind_feedback;
static PFN_vkCmdBeginTransformFeedbackEXT begin_feedback;
static PFN_vkCmdEndTransformFeedbackEXT end_feedback;
static int wrong, cases;

static VkDeviceMemory allocate(VkMemoryRequirements need, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++) {
        if (!(need.memoryTypeBits >> i & 1) || (p.memoryTypes[i].propertyFlags & flags) != flags)
            continue;
        VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, i};
        VkDeviceMemory memory;
        CHECK(vkAllocateMemory(device, &info, 0, &memory));
        return memory;
    }
    exit(101);
}

static VkShaderModule load(const char *dir, const char *stage) {
    char path[1024];
    static uint32_t code[8192];
    snprintf(path, sizeof(path), "%s/%s.spv", dir, stage);
    FILE *f = fopen(path, "rb");
    if (!f) exit(102);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

static VkPipeline make_pipeline(const char *dir, enum split split) {
    static const struct {
        VkShaderStageFlagBits stage;
        const char *name;
    } all[] = {{VK_SHADER_STAGE_VERTEX_BIT, "vert"},
               {VK_SHADER_STAGE_FRAGMENT_BIT, "frag"},
               {VK_SHADER_STAGE_GEOMETRY_BIT, "geom"},
               {VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, "tesc"},
               {VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, "tese"}};
    VkPipelineShaderStageCreateInfo stages[4];
    uint32_t count = 0;
    for (uint32_t i = 0; i < ARRAY(all); i++) {
        if (i < 2 || (i == 2 && split == GEOMETRY) || (i > 2 && split == TESSELLATION))
            stages[count++] = (VkPipelineShaderStageCreateInfo){
                VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, all[i].stage,
                load(dir, !i && split == FEEDBACK ? "capture" : all[i].name),
                "main"};
    }
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, 0, 0,
        split == TESSELLATION ? VK_PRIMITIVE_TOPOLOGY_PATCH_LIST
        : split == FAN        ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN
                              : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkPipelineTessellationStateCreateInfo patches = {
        VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO, 0, 0, 3};
    VkViewport viewport = {0, 0, SIZE, SIZE, 0, 1};
    VkRect2D scissor = {{0, 0}, {SIZE, SIZE}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &scissor};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, 0, 0, VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState blends[2] = {{.colorWriteMask = 15},
                                                     {.colorWriteMask = 15}};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 2,
        .pAttachments = blends};
    VkFormat formats[2] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM};
    uint32_t swapped[2] = {1, 0};
    VkRenderingAttachmentLocationInfoKHR locations = {
        VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_LOCATION_INFO_KHR, 0, 2, swapped};
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               split == LOCATIONS ? &locations : 0, 0, 2, formats};
    VkGraphicsPipelineCreateInfo info = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                         &rendering,
                                         0,
                                         count,
                                         stages,
                                         &input,
                                         &assembly,
                                         &patches,
                                         &viewports,
                                         &raster,
                                         &samples,
                                         0,
                                         &blend,
                                         0,
                                         layout};
    VkPipeline pipeline;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &pipeline));
    return pipeline;
}

static void setup(const char *dir) {
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "occlusion",
                             .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    if (!n) exit(103);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceRobustness2FeaturesEXT robust = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT, 0, VK_TRUE};
    VkPhysicalDeviceIndexTypeUint8FeaturesEXT index8 = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_INDEX_TYPE_UINT8_FEATURES_EXT, &robust, VK_TRUE};
    VkPhysicalDeviceTransformFeedbackFeaturesEXT feedback = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TRANSFORM_FEEDBACK_FEATURES_EXT, &index8, VK_TRUE};
    VkPhysicalDeviceDynamicRenderingLocalReadFeaturesKHR local = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_LOCAL_READ_FEATURES_KHR, &feedback,
        VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &local, .hostQueryReset = VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &f12, .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.robustBufferAccess = VK_TRUE,
                                         .occlusionQueryPrecise = VK_TRUE,
                                         .inheritedQueries = VK_TRUE,
                                         .geometryShader = VK_TRUE,
                                         .tessellationShader = VK_TRUE};
    const char *extensions[] = {
        VK_EXT_ROBUSTNESS_2_EXTENSION_NAME, VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME,
        VK_EXT_TRANSFORM_FEEDBACK_EXTENSION_NAME,
        VK_KHR_DYNAMIC_RENDERING_LOCAL_READ_EXTENSION_NAME};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                                      &f13,
                                      0,
                                      1,
                                      &queue_info,
                                      0,
                                      0,
                                      ARRAY(extensions),
                                      extensions,
                                      &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    set_locations = (void *)vkGetDeviceProcAddr(device, "vkCmdSetRenderingAttachmentLocationsKHR");
    bind_feedback = (void *)vkGetDeviceProcAddr(device, "vkCmdBindTransformFeedbackBuffersEXT");
    begin_feedback = (void *)vkGetDeviceProcAddr(device, "vkCmdBeginTransformFeedbackEXT");
    end_feedback = (void *)vkGetDeviceProcAddr(device, "vkCmdEndTransformFeedbackEXT");

    for (int i = 0; i < 2; i++) {
        VkImageCreateInfo image = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                                   .imageType = VK_IMAGE_TYPE_2D,
                                   .format = VK_FORMAT_R8G8B8A8_UNORM,
                                   .extent = {SIZE, SIZE, 1},
                                   .mipLevels = 1,
                                   .arrayLayers = 1,
                                   .samples = VK_SAMPLE_COUNT_1_BIT,
                                   .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                                            VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT};
        CHECK(vkCreateImage(device, &image, 0, &images[i]));
        VkMemoryRequirements need;
        vkGetImageMemoryRequirements(device, images[i], &need);
        CHECK(vkBindImageMemory(device, images[i], allocate(need, 0), 0));
        VkImageViewCreateInfo view = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                                      .image = images[i],
                                      .viewType = VK_IMAGE_VIEW_TYPE_2D,
                                      .format = VK_FORMAT_R8G8B8A8_UNORM,
                                      .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        CHECK(vkCreateImageView(device, &view, 0, &views[i]));
    }

    VkBufferCreateInfo buffer_info = {
        VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, 0, 0, 65536,
        VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT |
            VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_BUFFER_BIT_EXT};
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(device, buffer, &need);
    VkDeviceMemory memory = allocate(need, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                               VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    char *map;
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&map));
    uint16_t indices[3] = {0, 1, 2};
    uint8_t bytes[3] = {0, 1, 2};
    VkDrawIndirectCommand draw = {3, 1, 0, 0};
    VkDrawIndexedIndirectCommand indexed = {3, 1, 0, 0, 0};
    memcpy(map + 2, indices, sizeof(indices));
    memcpy(map + 17, bytes, sizeof(bytes));
    memcpy(map + 64, &draw, sizeof(draw));
    memcpy(map + 128, &indexed, sizeof(indexed));

    VkPushConstantRange push = {VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(float)};
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .pushConstantRangeCount = 1,
                                              .pPushConstantRanges = &push};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    for (int i = 0; i < SPLITS; i++)
        pipelines[i] = make_pipeline(dir, i);
    VkCommandPoolCreateInfo commands = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    CHECK(vkCreateCommandPool(device, &commands, 0, &command_pool));
}

static void new_pool(void) {
    VkQueryPoolCreateInfo info = {VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, 0, 0,
                                  VK_QUERY_TYPE_OCCLUSION, 64};
    CHECK(vkCreateQueryPool(device, &info, 0, &pool));
}

static VkCommandBuffer begin(int secondary) {
    VkCommandBufferAllocateInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                        command_pool, secondary, 1};
    VkCommandBuffer cmd;
    CHECK(vkAllocateCommandBuffers(device, &info, &cmd));
    VkFormat formats[2] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM};
    VkCommandBufferInheritanceRenderingInfo rendering = {
        VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_RENDERING_INFO,
        .colorAttachmentCount = 2,
        .pColorAttachmentFormats = formats,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkCommandBufferInheritanceInfo inherit = {
        VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO, &rendering, .occlusionQueryEnable = 1,
        .queryFlags = VK_QUERY_CONTROL_PRECISE_BIT};
    VkCommandBufferBeginInfo begin_info = {
        VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, 0,
        secondary ? VK_COMMAND_BUFFER_USAGE_RENDER_PASS_CONTINUE_BIT : 0, secondary ? &inherit : 0};
    CHECK(vkBeginCommandBuffer(cmd, &begin_info));
    return cmd;
}

static void submit(VkCommandBuffer cmd) {
    CHECK(vkEndCommandBuffer(cmd));
    VkSubmitInfo info = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                         .pCommandBuffers = &cmd};
    CHECK(vkQueueSubmit(queue, 1, &info, 0));
    /* The query still holds its last result until the GPU gets to the reset. */
    CHECK(vkQueueWaitIdle(queue));
}

static void begin_rendering(VkCommandBuffer cmd, VkRenderingFlags flags) {
    VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0,
                               VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
                               VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT};
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                         VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 1, &barrier, 0, 0, 0, 0);
    VkRenderingAttachmentInfo colors[2];
    for (int i = 0; i < 2; i++)
        colors[i] = (VkRenderingAttachmentInfo){
            VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, 0, views[i], VK_IMAGE_LAYOUT_GENERAL,
            .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
    VkRenderingInfo info = {VK_STRUCTURE_TYPE_RENDERING_INFO,
                            0,
                            flags,
                            {{0, 0}, {SIZE, SIZE}},
                            1,
                            0,
                            2,
                            colors};
    vkCmdBeginRendering(cmd, &info);
}

static void locations(VkCommandBuffer cmd, int swap) {
    uint32_t map[2] = {swap, !swap};
    VkRenderingAttachmentLocationInfoKHR info = {
        VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_LOCATION_INFO_KHR, 0, 2, map};
    set_locations(cmd, &info);
}

static void draw(VkCommandBuffer cmd, enum split split, float hidden) {
    vkCmdPushConstants(cmd, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(hidden), &hidden);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipelines[split]);
    VkDeviceSize offset = 4096;
    VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0,
                               VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_SHADER_WRITE_BIT,
                               VK_ACCESS_INPUT_ATTACHMENT_READ_BIT};
    VkClearAttachment clear = {VK_IMAGE_ASPECT_COLOR_BIT, 0};
    VkClearRect rect = {{{0, 0}, {SIZE / 2, SIZE}}, 0, 1};
    switch (split) {
    case LOCATIONS:
        locations(cmd, 1);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        locations(cmd, 0);
        break;
    case BARRIER:
        vkCmdPipelineBarrier(cmd,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT |
                                 VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
                             VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_DEPENDENCY_BY_REGION_BIT, 1,
                             &barrier, 0, 0, 0, 0);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        break;
    case FEEDBACK:
        bind_feedback(cmd, 0, 1, &buffer, &offset, &offset);
        begin_feedback(cmd, 0, 0, 0, 0);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        end_feedback(cmd, 0, 0, 0, 0);
        break;
    case FAN:
        vkCmdDrawIndirect(cmd, buffer, 64, 1, 0);
        break;
    case INDEX8:
        vkCmdBindIndexBuffer(cmd, buffer, 17, VK_INDEX_TYPE_UINT8_EXT);
        vkCmdDrawIndexedIndirect(cmd, buffer, 128, 1, 0);
        break;
    case UNALIGNED:
        vkCmdBindIndexBuffer(cmd, buffer, 2, VK_INDEX_TYPE_UINT16);
        vkCmdDrawIndexedIndirect(cmd, buffer, 128, 1, 0);
        break;
    case CLEAR:
        vkCmdClearAttachments(cmd, 1, &clear, 1, &rect);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        break;
    default:
        vkCmdDraw(cmd, 3, 1, 0, 0);
    }
}

/* visible, split draw, visible */
static void body(VkCommandBuffer cmd, enum split split, float hidden) {
    draw(cmd, NONE, 0);
    draw(cmd, split, hidden);
    draw(cmd, NONE, 0);
}

static void expect(uint32_t query, uint64_t want, int precise, const char *what, const char *how) {
    uint64_t got[2] = {0, 0};
    CHECK(vkGetQueryPoolResults(device, pool, query, 1, sizeof(got), got, sizeof(got),
                                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT |
                                    VK_QUERY_RESULT_WITH_AVAILABILITY_BIT));
    int ok = got[1] && (precise ? got[0] == want : !!got[0] == !!want);
    printf("%-28s %-46s got %6llu want %6llu %s\n", what, how, got[0], want, ok ? "ok" : "WRONG");
    wrong += !ok;
    cases++;
}

int main(int argc, char **argv) {
    if (argc != 2) return 104;
    setup(argv[1]);
    new_pool();
    VkCommandBuffer cmd = begin(0);
    for (int i = 0; i < 2; i++) {
        VkImageMemoryBarrier to_general = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                                           .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
                                           .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                                           .image = images[i],
                                           .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0,
                                                                1}};
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, 0, 0, 0, 1,
                             &to_general);
    }
    submit(cmd);

    /* One query per pass. Query 0 every time, reset on the GPU or the CPU. */
    for (int split = 0; split < SPLITS; split++)
        for (int hidden = 0; hidden < 2; hidden++)
            for (int precise = 0; precise < 2; precise++) {
                cmd = begin(0);
                if (precise) {
                    vkCmdResetQueryPool(cmd, pool, 0, 1);
                } else {
                    vkResetQueryPool(device, pool, 0, 1);
                }
                begin_rendering(cmd, 0);
                vkCmdBeginQuery(cmd, pool, 0, precise ? VK_QUERY_CONTROL_PRECISE_BIT : 0);
                body(cmd, split, hidden);
                vkCmdEndQuery(cmd, pool, 0);
                vkCmdEndRendering(cmd);
                submit(cmd);
                expect(0, (hidden ? 2 : 3) * SAMPLES, precise, split_name[split],
                       hidden ? "nothing visible after the split" : "visible after the split");
            }

    /* A visible draw, then a split that ends in nothing visible. */
    for (int split = 0; split < SPLITS; split++) {
        cmd = begin(0);
        vkCmdResetQueryPool(cmd, pool, 0, 1);
        begin_rendering(cmd, 0);
        vkCmdBeginQuery(cmd, pool, 0, 0);
        draw(cmd, NONE, 0);
        draw(cmd, split, 1);
        vkCmdEndQuery(cmd, pool, 0);
        vkCmdEndRendering(cmd);
        submit(cmd);
        expect(0, 1, 0, split_name[split], "last draw hidden, not precise");
    }

    /* Every split in one pass, a query each, and hidden ones between them. */
    cmd = begin(0);
    vkCmdResetQueryPool(cmd, pool, 0, 64);
    begin_rendering(cmd, 0);
    for (int split = 0; split < SPLITS; split++) {
        vkCmdBeginQuery(cmd, pool, 2 * split, VK_QUERY_CONTROL_PRECISE_BIT);
        body(cmd, split, 0);
        vkCmdEndQuery(cmd, pool, 2 * split);
        draw(cmd, split, 0);
        vkCmdBeginQuery(cmd, pool, 2 * split + 1, VK_QUERY_CONTROL_PRECISE_BIT);
        draw(cmd, NONE, 1);
        draw(cmd, split, 1);
        vkCmdEndQuery(cmd, pool, 2 * split + 1);
    }
    vkCmdEndRendering(cmd);
    submit(cmd);
    for (int split = 0; split < SPLITS; split++) {
        expect(2 * split, 3 * SAMPLES, 1, split_name[split], "many queries in one pass");
        expect(2 * split + 1, 0, 1, split_name[split], "many queries in one pass, hidden");
    }

    /* One query around two passes, then the same query again in the same command buffer. The
     * first result is copied out before the reset. */
    cmd = begin(0);
    vkCmdResetQueryPool(cmd, pool, 0, 2);
    vkCmdBeginQuery(cmd, pool, 0, VK_QUERY_CONTROL_PRECISE_BIT);
    for (int i = 0; i < 2; i++) {
        begin_rendering(cmd, 0);
        draw(cmd, NONE, 0);
        vkCmdEndRendering(cmd);
    }
    vkCmdEndQuery(cmd, pool, 0);
    submit(cmd);
    expect(0, 2 * SAMPLES, 1, "two passes", "query begun outside them");

    cmd = begin(0);
    for (int round = 0; round < 3; round++) {
        vkCmdResetQueryPool(cmd, pool, 0, 1);
        begin_rendering(cmd, 0);
        vkCmdBeginQuery(cmd, pool, 0, VK_QUERY_CONTROL_PRECISE_BIT);
        body(cmd, GEOMETRY, round == 2);
        vkCmdEndQuery(cmd, pool, 0);
        vkCmdEndRendering(cmd);
    }
    submit(cmd);
    expect(0, 2 * SAMPLES, 1, "same query three times", "one command buffer, reset between");

    /* Reset, passes and secondary command buffers in submits of their own. */
    cmd = begin(0);
    vkCmdResetQueryPool(cmd, pool, 0, 1);
    submit(cmd);
    VkCommandBuffer parts[2] = {begin(1), begin(1)};
    draw(parts[0], NONE, 0);
    draw(parts[0], GEOMETRY, 0);
    draw(parts[1], UNALIGNED, 1);
    draw(parts[1], TESSELLATION, 0);
    CHECK(vkEndCommandBuffer(parts[0]));
    CHECK(vkEndCommandBuffer(parts[1]));
    cmd = begin(0);
    begin_rendering(cmd, VK_RENDERING_CONTENTS_SECONDARY_COMMAND_BUFFERS_BIT);
    vkCmdBeginQuery(cmd, pool, 0, VK_QUERY_CONTROL_PRECISE_BIT);
    vkCmdExecuteCommands(cmd, 2, parts);
    vkCmdEndQuery(cmd, pool, 0);
    vkCmdEndRendering(cmd);
    submit(cmd);
    expect(0, 3 * SAMPLES, 1, "secondary command buffers", "reset in an earlier submit");

    /* A new pool takes the slots of the old one, results included. */
    vkDestroyQueryPool(device, pool, 0);
    new_pool();
    cmd = begin(0);
    vkCmdResetQueryPool(cmd, pool, 0, 64);
    begin_rendering(cmd, 0);
    for (int i = 0; i < 64; i++) {
        vkCmdBeginQuery(cmd, pool, i, VK_QUERY_CONTROL_PRECISE_BIT);
        draw(cmd, NONE, i & 1);
        vkCmdEndQuery(cmd, pool, i);
    }
    vkCmdEndRendering(cmd);
    submit(cmd);
    for (int i = 0; i < 4; i++)
        expect(i, i & 1 ? 0 : SAMPLES, 1, "new pool, old slots", i & 1 ? "hidden" : "visible");

    CHECK(vkDeviceWaitIdle(device));
    printf("cases=%d wrong=%d\n", cases, wrong);
    return wrong > 99 ? 99 : wrong;
}
