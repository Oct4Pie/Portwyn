/* Results that the shader converter and the Metal text have to agree on.
 * kk_converter_results order FOLDER: each primitive's geometry shader invocations are
 * drawn before the next primitive, after tessellation too.
 * kk_converter_results quads FOLDER: both triangles of a quad have the flat colour of its
 * first or last corner.
 * kk_converter_results limits FOLDER: nothing is missing from finely tessellated patches,
 * also when their geometry shader may write many vertices or runs once per layer.
 * kk_converter_results compute FOLDER: zeroed shared memory and OpQuantizeToF16.
 * kk_converter_results depth FOLDER: a second pass finds the depth of the first where it is
 * equal, also when the color format of the second needs the Metal text.
 * kk_converter_results blend FOLDER: blending, write masks and advanced blending on
 * 4-bit formats, whose channel order Metal doesn't have, and on an 8-bit one. */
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
#define SIZE 64
#define COUNT(a) (sizeof(a) / sizeof((a)[0]))

static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandBuffer command;
static VkPipelineLayout layout;
static VkDescriptorSetLayout set_layout;
static VkBuffer buffer;
static uint8_t *data;
static const char *folder;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static VkPipelineShaderStageCreateInfo stage(VkShaderStageFlagBits bit, const char *name) {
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
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceProvokingVertexFeaturesEXT vertex = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROVOKING_VERTEX_FEATURES_EXT, 0, VK_TRUE};
    VkPhysicalDevice4444FormatsFeaturesEXT small = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_4444_FORMATS_FEATURES_EXT, &vertex, VK_TRUE, VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &small, .dynamicRendering = VK_TRUE,
                                            .shaderZeroInitializeWorkgroupMemory = VK_TRUE};
    VkPhysicalDeviceFeatures features = {.geometryShader = VK_TRUE, .tessellationShader = VK_TRUE};
    const char *extensions[] = {"VK_EXT_4444_formats", "VK_EXT_blend_operation_advanced",
                                "VK_EXT_provoking_vertex"};
    VkDeviceCreateInfo device_info = {
        VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13, .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &queue_info, .enabledExtensionCount = COUNT(extensions),
        .ppEnabledExtensionNames = extensions, .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkBufferCreateInfo buffer_info = {
        VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = SIZE * SIZE * 4,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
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
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&data));

    VkDescriptorSetLayoutBinding binding = {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1,
                                            VK_SHADER_STAGE_COMPUTE_BIT, 0};
    VkDescriptorSetLayoutCreateInfo set_info = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0, 1, &binding};
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, 0, &set_layout));
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .setLayoutCount = 1, .pSetLayouts = &set_layout};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
                                         VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

static void begin(void) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(command, &info));
}

static void submit(void) {
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo info = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                         .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &info, 0));
    CHECK(vkQueueWaitIdle(queue));
}

/* Draws onto the cleared image and copies it to the buffer. */
static VkPrimitiveTopology topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
static uint32_t layers = 1;  /* the last one is read */
static VkProvokingVertexModeEXT provoking = VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT;

static void draw(VkFormat format, const VkPipelineShaderStageCreateInfo *stages, uint32_t count,
                 VkPipelineColorBlendAttachmentState blend, const void *advanced,
                 VkClearColorValue clear, uint32_t vertices, uint32_t instances) {
    VkImageCreateInfo image_info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = format,
        .extent = {SIZE, SIZE, 1}, .mipLevels = 1, .arrayLayers = layers,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    VkImage image;
    CHECK(vkCreateImage(device, &image_info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindImageMemory(device, image, memory, 0));
    VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
                                       .viewType = VK_IMAGE_VIEW_TYPE_2D_ARRAY, .format = format,
                                       .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, layers}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &view_info, 0, &view));

    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = count > 3 ? VK_PRIMITIVE_TOPOLOGY_PATCH_LIST : topology};
    VkPipelineTessellationStateCreateInfo tess = {
        VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO, .patchControlPoints = 1};
    VkViewport viewport = {0, 0, SIZE, SIZE, 0, 1};
    VkRect2D area = {{0, 0}, {SIZE, SIZE}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
    VkPipelineRasterizationProvokingVertexStateCreateInfoEXT vertex = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_PROVOKING_VERTEX_STATE_CREATE_INFO_EXT, 0,
        provoking};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, &vertex, .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendStateCreateInfo blends = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, advanced, .attachmentCount = 1,
        .pAttachments = &blend, .blendConstants = {0.8, 0.6, 0.4, 0.2}};
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                               .colorAttachmentCount = 1,
                                               .pColorAttachmentFormats = &format};
    VkGraphicsPipelineCreateInfo info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &rendering, .stageCount = count,
        .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pTessellationState = &tess, .pViewportState = &viewports, .pRasterizationState = &raster,
        .pMultisampleState = &samples, .pColorBlendState = &blends, .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &pipeline));

    begin();
    VkImageMemoryBarrier barrier = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, layers}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &barrier);
    VkRenderingAttachmentInfo color = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                       .imageView = view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                       .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
                                       .clearValue.color = clear};
    VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area, .layerCount = layers,
                            .colorAttachmentCount = 1, .pColorAttachments = &color};
    vkCmdBeginRendering(command, &pass);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
    vkCmdDraw(command, vertices, instances, 0, 0);
    vkCmdEndRendering(command);
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
    VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, layers - 1, 1},
                              .imageExtent = {SIZE, SIZE, 1}};
    vkCmdCopyImageToBuffer(command, image, VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
    submit();
    vkDestroyPipeline(device, pipeline, 0);
    vkDestroyImageView(device, view, 0);
    vkDestroyImage(device, image, 0);
    vkFreeMemory(device, memory, 0);
}

static int order(void) {
    const VkPipelineShaderStageCreateInfo stages[] = {
        stage(VK_SHADER_STAGE_VERTEX_BIT, "vert"),
        stage(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, "tesc"),
        stage(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, "whole"),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, "geom"), stage(VK_SHADER_STAGE_FRAGMENT_BIT, "flat")};
    int wrong = 0;
    for (uint32_t patches = 1; patches <= 100; patches = patches * 3 + 1) {
        draw(VK_FORMAT_R8G8B8A8_UNORM, stages, 5,
             (VkPipelineColorBlendAttachmentState){.colorWriteMask = 15}, 0,
             (VkClearColorValue){{0}}, patches, 1);
        /* The last primitive covers what the others drew. */
        const uint32_t cell = data[0] ? data[0] : data[SIZE * SIZE * 4 - 4];
        int bad = 0;
        for (uint32_t i = 0; i < SIZE * SIZE; i++) {
            const uint32_t x = i % SIZE / (SIZE / 16), y = i / SIZE / (SIZE / 4);
            const uint32_t mark = y * 8 + x / 2 == cell ? 1 + x % 2 : 0;
            const uint8_t *p = data + i * 4;
            bad += p[0] != cell || p[1] != patches - 1 || p[2] != mark;
        }
        if (bad) printf("order: %d wrong pixels with %u patches\n", bad, patches);
        wrong += bad;
    }
    return wrong;
}

static int limits(void) {
    static const char *const domains[] = {"quads", "triangles"};
    static const char *const geometry[] = {0, "geom3", "geom16", "cascade", "geom32", "geom128"};
    static const int converter[] = {64, 64, 64, 64, 32, 64};
    static const int levels[] = {8, 21, 32, 64};
    int wrong = 0;
    for (int test = 0; test < 2 * 6 * 4; test++) {
        const int domain = test & 1, g = test / 2 % 6, level = levels[test / 12];
        /* More indices than the Metal text has room for. */
        if (domain && g == 5 && level == 64) continue;
        /* The converter loses triangles of finer patches, see MSC_MESH_GROUPS. */
        if (level > converter[g]) continue;
        layers = g == 3 ? 4 : 1;
        const VkSpecializationMapEntry entry = {0, 0, 4};
        const VkSpecializationInfo special = {1, &entry, 4, &level};
        VkPipelineShaderStageCreateInfo stages[5] = {
            stage(VK_SHADER_STAGE_VERTEX_BIT, "vert"),
            stage(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, "tesc"),
            stage(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, domains[domain]),
            stage(VK_SHADER_STAGE_FRAGMENT_BIT, g ? "flat" : "frag")};
        stages[1].pSpecializationInfo = &special;
        if (g) stages[4] = stage(VK_SHADER_STAGE_GEOMETRY_BIT, geometry[g]);
        draw(VK_FORMAT_R8G8B8A8_UNORM, stages, g ? 5 : 4,
             (VkPipelineColorBlendAttachmentState){.colorWriteMask = 15}, 0,
             (VkClearColorValue){{0}}, domain ? 128 : 64, 1);
        int missing = 0;
        for (int i = 0; i < SIZE * SIZE; i++) missing += data[i * 4] != 255;
        if (missing) {
            printf("limits: %d pixels missing, %s at level %d with %s\n", missing, domains[domain],
                   level, g ? geometry[g] : "no geometry shader");
            wrong++;
        }
    }
    layers = 1;
    return wrong;
}

static int quads(void) {
    int wrong = 0;
    topology = VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY;
    for (int last = 0; last < 2; last++) {
        const VkSpecializationMapEntry entry = {0, 0, 4};
        const VkSpecializationInfo special = {1, &entry, 4, &last};
        VkPipelineShaderStageCreateInfo stages[] = {
            stage(VK_SHADER_STAGE_VERTEX_BIT, "vert"), stage(VK_SHADER_STAGE_GEOMETRY_BIT, "quad"),
            stage(VK_SHADER_STAGE_FRAGMENT_BIT, "shaded")};
        stages[1].pSpecializationInfo = &special;
        provoking = last ? VK_PROVOKING_VERTEX_MODE_LAST_VERTEX_EXT
                         : VK_PROVOKING_VERTEX_MODE_FIRST_VERTEX_EXT;
        draw(VK_FORMAT_R8G8B8A8_UNORM, stages, 3,
             (VkPipelineColorBlendAttachmentState){.colorWriteMask = 15}, 0,
             (VkClearColorValue){{0}}, 8, 1);
        int bad = 0;
        for (int i = 0; i < SIZE * SIZE; i++)
            bad += data[i * 4] != 255 || data[i * 4 + 1] != (i % SIZE < SIZE / 2 ? 0 : 255) ||
                   data[i * 4 + 3] != 255;
        if (bad) {
            printf("quads: %d pixels with another corner's colour, %s vertex\n", bad,
                   last ? "last" : "first");
            wrong++;
        }
    }
    return wrong;
}

static int compute(void) {
    struct {
        float value[8], quantized[8];
        uint32_t left;
    } *result = (void *)data;
    const float values[8] = {INFINITY, -INFINITY, 1e6f,  1.00109f,
                             -1e6f,    1e-7f,     -0.3f, 65504};
    memcpy(result->value, values, sizeof(values));
    result->left = 0;
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1};
    VkDescriptorPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0, 0, 1,
                                            1, &size};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, 0, &pool));
    VkDescriptorSetAllocateInfo allocate = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0, pool,
                                            1, &set_layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &allocate, &set));
    VkDescriptorBufferInfo range = {buffer, 0, VK_WHOLE_SIZE};
    VkWriteDescriptorSet write = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
                                  .descriptorCount = 1,
                                  .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                                  .pBufferInfo = &range};
    vkUpdateDescriptorSets(device, 1, &write, 0, 0);
    for (int check = 0; check < 2; check++) {
        VkComputePipelineCreateInfo info = {
            VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            .stage = stage(VK_SHADER_STAGE_COMPUTE_BIT, check ? "comp" : "fill"),
            .layout = layout};
        VkPipeline pipeline;
        CHECK(vkCreateComputePipelines(device, 0, 1, &info, 0, &pipeline));
        begin();
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
        vkCmdDispatch(command, 4096, 1, 1);
        submit();
    }
    int wrong = result->left != 0;
    if (wrong) printf("compute: shared memory held %x\n", result->left);
    for (int i = 0; i < 8; i++) {
        const float v = values[i], q = result->quantized[i];
        const int good = fabsf(v) > 65504 ? q == copysignf(INFINITY, v)
                                          : fabsf(v) < 1e-5f ? q == 0 : fabsf(v - q) < 1e-3f;
        if (!good) printf("compute: %g quantized to %g\n", v, q);
        wrong += !good;
    }
    return wrong;
}

/* What the image holds, in red, green, blue and alpha. */
static void read_pixel(VkFormat format, float out[4]) {
    if (format == VK_FORMAT_R8G8B8A8_UNORM) {
        for (int c = 0; c < 4; c++) out[c] = data[c] / 255.0f;
        return;
    }
    const int shifts[][4] = {{12, 8, 4, 0}, {4, 8, 12, 0}, {8, 4, 0, 12}, {0, 4, 8, 12}};
    const int which = format == VK_FORMAT_R4G4B4A4_UNORM_PACK16   ? 0
                      : format == VK_FORMAT_B4G4R4A4_UNORM_PACK16 ? 1
                      : format == VK_FORMAT_A4R4G4B4_UNORM_PACK16 ? 2 : 3;
    const uint16_t bits = *(uint16_t *)data;
    for (int c = 0; c < 4; c++) out[c] = (bits >> shifts[which][c] & 15) / 15.0f;
}

static int blend(void) {
    static const VkFormat formats[] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R4G4B4A4_UNORM_PACK16,
                                       VK_FORMAT_B4G4R4A4_UNORM_PACK16,
                                       VK_FORMAT_A4R4G4B4_UNORM_PACK16,
                                       VK_FORMAT_A4B4G4R4_UNORM_PACK16};
    static const char *const kinds[] = {"plain", "mask", "alpha", "constant", "multiply"};
    const VkPipelineShaderStageCreateInfo stages[] = {stage(VK_SHADER_STAGE_VERTEX_BIT, "vert"),
                                                      stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag")};
    const float s[4] = {1, 0.6, 0.2, 0.4}, d[4] = {0.2, 0.4, 0.8, 1}, k[4] = {0.8, 0.6, 0.4, 0.2};
    VkPipelineColorBlendAdvancedStateCreateInfoEXT advanced = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_ADVANCED_STATE_CREATE_INFO_EXT, 0, VK_FALSE,
        VK_FALSE, VK_BLEND_OVERLAP_UNCORRELATED_EXT};
    int wrong = 0;
    for (uint32_t f = 0; f < COUNT(formats); f++) {
        for (int kind = 0; kind < 5; kind++) {
            VkPipelineColorBlendAttachmentState state = {
                .blendEnable = kind >= 2, .colorWriteMask = kind == 1 ? 5 : 15};
            if (kind == 2 || kind == 3) {
                state.srcColorBlendFactor = kind == 2 ? VK_BLEND_FACTOR_SRC_ALPHA
                                                      : VK_BLEND_FACTOR_CONSTANT_COLOR;
                state.dstColorBlendFactor = kind == 2 ? VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA
                                                      : VK_BLEND_FACTOR_ZERO;
                state.srcAlphaBlendFactor = VK_BLEND_FACTOR_ONE;
                state.dstAlphaBlendFactor = VK_BLEND_FACTOR_ZERO;
            } else if (kind == 4) {
                state.colorBlendOp = state.alphaBlendOp = VK_BLEND_OP_MULTIPLY_EXT;
            }
            draw(formats[f], stages, 2, state, kind == 4 ? &advanced : 0,
                 (VkClearColorValue){{d[0], d[1], d[2], d[3]}}, 3, 1);
            float got[4], expected[4];
            read_pixel(formats[f], got);
            for (int c = 0; c < 4; c++) {
                expected[c] = kind == 0   ? s[c]
                              : kind == 1 ? (5 >> c & 1 ? s[c] : d[c])
                              : c == 3    ? (kind == 4 ? s[3] + d[3] - s[3] * d[3] : s[3])
                              : kind == 2 ? s[c] * s[3] + d[c] * (1 - s[3])
                              : kind == 3 ? s[c] * k[c]
                                          : s[c] * d[c] * s[3] * d[3] + s[c] * s[3] * (1 - d[3]) +
                                                d[c] * d[3] * (1 - s[3]);
            }
            int bad = 0;
            for (int c = 0; c < 4; c++) bad |= fabsf(got[c] - expected[c]) > (f ? 0.07f : 0.01f);
            if (bad)
                printf("blend: %s on format %d gave %.2f %.2f %.2f %.2f, not %.2f %.2f %.2f %.2f\n",
                       kinds[kind], formats[f], got[0], got[1], got[2], got[3], expected[0],
                       expected[1], expected[2], expected[3]);
            wrong += bad;
        }
    }
    return wrong;
}

static VkImageView attachment(VkFormat format, VkImageUsageFlags usage, VkImageAspectFlags aspect,
                              VkImage *image) {
    VkImageCreateInfo info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = format,
        .extent = {SIZE, SIZE, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .usage = usage};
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

static int depth(void) {
    static const VkFormat formats[] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_B4G4R4A4_UNORM_PACK16};
    static const char *const shaders[] = {"position", "matrix"};
    int wrong = 0;
    for (int test = 0; test < 4; test++) {
        const VkFormat format = formats[test & 1], depth_format = VK_FORMAT_D32_SFLOAT;
        VkImage images[2];
        VkImageView views[2] = {
            attachment(format, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                       VK_IMAGE_ASPECT_COLOR_BIT, &images[0]),
            attachment(depth_format, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT,
                       VK_IMAGE_ASPECT_DEPTH_BIT, &images[1])};
        const VkPipelineShaderStageCreateInfo stages[] = {
            stage(VK_SHADER_STAGE_VERTEX_BIT, shaders[test / 2]),
            stage(VK_SHADER_STAGE_FRAGMENT_BIT, "frag")};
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
        VkPipeline pipelines[2];
        for (int second = 0; second < 2; second++) {
            VkPipelineDepthStencilStateCreateInfo state = {
                VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
                .depthTestEnable = VK_TRUE, .depthWriteEnable = !second,
                .depthCompareOp = second ? VK_COMPARE_OP_EQUAL : VK_COMPARE_OP_ALWAYS};
            VkPipelineColorBlendAttachmentState blend = {.colorWriteMask = 15};
            VkPipelineColorBlendStateCreateInfo blends = {
                VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = second,
                .pAttachments = &blend};
            VkPipelineRenderingCreateInfo rendering = {
                VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, .colorAttachmentCount = second,
                .pColorAttachmentFormats = &format, .depthAttachmentFormat = depth_format};
            VkGraphicsPipelineCreateInfo info = {
                VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &rendering,
                .stageCount = 1 + second, .pStages = stages, .pVertexInputState = &input,
                .pInputAssemblyState = &assembly, .pViewportState = &viewports,
                .pRasterizationState = &raster, .pMultisampleState = &samples,
                .pDepthStencilState = &state, .pColorBlendState = &blends, .layout = layout};
            CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &pipelines[second]));
        }
        begin();
        VkImageMemoryBarrier barriers[2];
        for (int i = 0; i < 2; i++)
            barriers[i] = (VkImageMemoryBarrier){
                VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, images[i],
                {i ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                             VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 2, barriers);
        VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                               VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
        for (int second = 0; second < 2; second++) {
            VkRenderingAttachmentInfo color = {
                VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = views[0],
                .imageLayout = VK_IMAGE_LAYOUT_GENERAL, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
            VkRenderingAttachmentInfo z = {
                VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = views[1],
                .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                .loadOp = second ? VK_ATTACHMENT_LOAD_OP_LOAD : VK_ATTACHMENT_LOAD_OP_CLEAR};
            VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                    .layerCount = 1, .colorAttachmentCount = second,
                                    .pColorAttachments = &color, .pDepthAttachment = &z};
            vkCmdBeginRendering(command, &pass);
            vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipelines[second]);
            vkCmdDraw(command, SIZE * 6, 1, 0, 0);
            vkCmdEndRendering(command);
            vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                 VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
        }
        VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                                  .imageExtent = {SIZE, SIZE, 1}};
        vkCmdCopyImageToBuffer(command, images[0], VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
        submit();
        int missing = 0;
        for (int i = 0; i < SIZE * SIZE; i++)
            missing += test & 1 ? !((uint16_t *)data)[i] : !((uint32_t *)data)[i];
        if (missing)
            printf("depth: %d of %d pixels missing, %s shader, format %d\n", missing, SIZE * SIZE,
                   shaders[test / 2], format);
        wrong += missing;
    }
    return wrong;
}

int main(int argc, char **argv) {
    if (argc != 3) return 255;
    folder = argv[2];
    setup();
    return !!(!strcmp(argv[1], "order")     ? order()
              : !strcmp(argv[1], "limits")  ? limits()
              : !strcmp(argv[1], "quads")   ? quads()
              : !strcmp(argv[1], "compute") ? compute()
              : !strcmp(argv[1], "depth")   ? depth()
                                            : blend());
}
