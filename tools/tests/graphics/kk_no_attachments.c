/* Passes without attachments draw every pixel, whatever size the driver gives
 * the target. One or two random passes run twice: as they are, and after a
 * hidden draw that needs the whole render area. Prints "wrong=N".
 * kk_no_attachments SHADER_DIR PASSES SEED */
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
#define BYTES (4u * 2048 * 2048)
#define MAX_DRAWS 6

enum kind { TRIANGLES, LINES, POINTS, WIREFRAME, GEOMETRY, TESSELLATION, KINDS };

static VkPhysicalDevice physical;
static VkDevice device;
static VkPipelineLayout layout;
static VkPipeline pipelines[KINDS][2];

static VkShaderModule load(const char *dir, const char *name) {
    static uint32_t code[8192];
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s.spv", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) exit(255);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

static void make_pipeline(const char *dir, enum kind kind, int multisampled) {
    const int plain = kind == GEOMETRY || kind == TESSELLATION;
    VkPipelineShaderStageCreateInfo stages[4];
    uint32_t count = 0;
#define STAGE(bit, name)                                                                           \
    stages[count++] = (VkPipelineShaderStageCreateInfo){                                           \
        VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, bit, load(dir, name), "main"}
    STAGE(VK_SHADER_STAGE_VERTEX_BIT, plain ? "plain" : "vert");
    STAGE(VK_SHADER_STAGE_FRAGMENT_BIT, "frag");
    if (kind == GEOMETRY) STAGE(VK_SHADER_STAGE_GEOMETRY_BIT, "geom");
    if (kind == TESSELLATION) {
        STAGE(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, "tesc");
        STAGE(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, "tese");
    }
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, 0, 0,
        kind == LINES          ? VK_PRIMITIVE_TOPOLOGY_LINE_LIST
        : kind == POINTS       ? VK_PRIMITIVE_TOPOLOGY_POINT_LIST
        : kind == TESSELLATION ? VK_PRIMITIVE_TOPOLOGY_PATCH_LIST
                               : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkPipelineTessellationStateCreateInfo patches = {
        VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO, 0, 0, 3};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .polygonMode = kind == WIREFRAME ? VK_POLYGON_MODE_LINE : VK_POLYGON_MODE_FILL,
        .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo samples = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, 0, 0,
        multisampled ? VK_SAMPLE_COUNT_4_BIT : VK_SAMPLE_COUNT_1_BIT};
    VkDynamicState states[] = {VK_DYNAMIC_STATE_VIEWPORT_WITH_COUNT,
                               VK_DYNAMIC_STATE_SCISSOR_WITH_COUNT};
    VkPipelineDynamicStateCreateInfo dynamic = {
        VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, 0, 0, 2, states};
    VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
    VkGraphicsPipelineCreateInfo info = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                         &rendering, 0, count, stages, &input, &assembly,
                                         &patches, &viewports, &raster, &samples, 0, 0, &dynamic,
                                         layout};
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &pipelines[kind][multisampled]));
}

static VkBuffer make_buffer(VkDeviceSize size, void **map) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
                               .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                                        VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, 0, &buffer));
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(device, buffer, &need);
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    uint32_t type = 0;
    while (!(need.memoryTypeBits >> type & 1) ||
           !(p.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT))
        type++;
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, map));
    return buffer;
}

/* rand() is also called by others in the process. */
static uint64_t state;
static uint32_t rnd(uint32_t n) {
    state = state * 6364136223846793005ull + 1442695040888963407ull;
    return (uint32_t)(state >> 33) % n;
}

struct draw {
    enum kind kind;
    uint32_t views, vertices, instances, seed;
    int indirect;
    float size;
    VkViewport viewport[4];
    VkRect2D scissor[4];
};

static void random_view(struct draw *d) {
    d->views = d->kind == GEOMETRY || d->kind == TESSELLATION ? 1 : 1 + rnd(4);
    for (uint32_t i = 0; i < d->views; i++) {
        /* A strip can reach the far edge without billions of pixels. */
        const int strip = rnd(4) ? 0 : 1 + rnd(2);
        float w = strip == 1 ? 16384 : 1 + rnd(1500) + rnd(4) * 0.25f;
        float h = strip == 2 ? 16384 : 1 + rnd(strip ? 40 : 900) + rnd(4) * 0.25f;
        if (strip == 2) w = 1 + rnd(40);
        VkViewport v = {(int)rnd(900) - 200 + rnd(4) * 0.25f, (int)rnd(900) - 200, w, h, 0, 1};
        /* On and just past a power of two. */
        if (rnd(5) == 0) v = (VkViewport){0, 0, 1024 + rnd(4) * 0.25f, 1024 + rnd(4) * 0.25f, 0, 1};
        if (rnd(3) == 0) v.y += v.height, v.height = -v.height;
        d->viewport[i] = v;
        if (rnd(2))
            d->scissor[i] = (VkRect2D){{0, 0}, {16384, 16384}};
        else
            d->scissor[i] = (VkRect2D){{rnd(1200), rnd(1200)}, {rnd(2500), rnd(2500)}};
    }
}

int main(int argc, char **argv) {
    if (argc != 4) return 255;
    const int passes = atoi(argv[2]);
    state = atoi(argv[3]);
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&ii, 0, &instance));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1, &priority};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .dynamicRendering = VK_TRUE};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &f13, .shaderOutputLayer = VK_TRUE,
                                            .shaderOutputViewportIndex = VK_TRUE};
    VkPhysicalDeviceFeatures f = {.fragmentStoresAndAtomics = VK_TRUE, .multiViewport = VK_TRUE,
                                  .geometryShader = VK_TRUE, .tessellationShader = VK_TRUE,
                                  .fillModeNonSolid = VK_TRUE, .largePoints = VK_TRUE,
                                  .occlusionQueryPrecise = VK_TRUE};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f12, .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &qi, .pEnabledFeatures = &f};
    CHECK(vkCreateDevice(physical, &di, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkDescriptorSetLayoutBinding binding = {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1,
                                            VK_SHADER_STAGE_FRAGMENT_BIT};
    VkDescriptorSetLayoutCreateInfo sli = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0,
                                           1, &binding};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &sli, 0, &set_layout));
    VkPushConstantRange push = {VK_SHADER_STAGE_VERTEX_BIT, 0, 16};
    VkPipelineLayoutCreateInfo pli = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0, 0, 1,
                                      &set_layout, 1, &push};
    CHECK(vkCreatePipelineLayout(device, &pli, 0, &layout));
    for (int i = 0; i < KINDS * 2; i++) make_pipeline(argv[1], i / 2, i & 1);

    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2};
    VkDescriptorPoolCreateInfo dpi = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0, 0, 2, 1,
                                      &size};
    VkDescriptorPool sets_pool;
    CHECK(vkCreateDescriptorPool(device, &dpi, 0, &sets_pool));
    VkDescriptorSet sets[2];
    uint32_t *counts[2];
    for (int i = 0; i < 2; i++) {
        VkDescriptorSetAllocateInfo si = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                          sets_pool, 1, &set_layout};
        CHECK(vkAllocateDescriptorSets(device, &si, &sets[i]));
        VkDescriptorBufferInfo range = {make_buffer(BYTES, (void **)&counts[i]), 0, BYTES};
        VkWriteDescriptorSet write = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, sets[i], 0, 0, 1,
                                      VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 0, &range};
        vkUpdateDescriptorSets(device, 1, &write, 0, 0);
    }
    VkDrawIndirectCommand *arguments;
    VkBuffer indirect = make_buffer(4096, (void **)&arguments);
    VkQueryPoolCreateInfo qpi = {VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                                 .queryType = VK_QUERY_TYPE_OCCLUSION, .queryCount = 2};
    VkQueryPool queries;
    CHECK(vkCreateQueryPool(device, &qpi, 0, &queries));
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pi, 0, &pool));
    VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool,
                                      VK_COMMAND_BUFFER_LEVEL_PRIMARY, 2};
    VkCommandBuffer commands[2];
    CHECK(vkAllocateCommandBuffers(device, &ca, commands));

    int wrong = 0;
    uint64_t samples = 0;
    for (int pass = 0; pass < passes; pass++) {
        static const VkRect2D areas[] = {{{0, 0}, {16384, 16384}}, {{0, 0}, {5000, 3000}},
                                         {{0, 0}, {700, 300}}, {{100, 50}, {2000, 2500}}};
        const VkRect2D area = areas[rnd(3) ? 0 : rnd(4)];
        const int multisampled = rnd(3) == 0;
        struct draw draws[MAX_DRAWS];
        const uint32_t draw_count = 1 + rnd(MAX_DRAWS), second = 1 + rnd(MAX_DRAWS);
        for (uint32_t i = 0; i < draw_count; i++) {
            struct draw *d = &draws[i];
            *d = i ? draws[i - 1] : (struct draw){0};
            d->kind = rnd(KINDS);
            if (!i || rnd(3) || d->views > 1) random_view(d);
            d->vertices = 3 * (1 + rnd(3));
            d->instances = 1 + rnd(5);
            d->seed = rnd(1u << 31);
            d->indirect = rnd(2);
            d->size = rnd(2) ? 1 + rnd(20) : 511;
            if (d->indirect)
                arguments[i] = (VkDrawIndirectCommand){d->vertices, d->instances, 0, 0};
        }
        CHECK(vkResetCommandPool(device, pool, 0));
        for (int whole = 0; whole < 2; whole++) {
            memset(counts[whole], 0, BYTES);
            VkCommandBuffer c = commands[whole];
            VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
            CHECK(vkBeginCommandBuffer(c, &begin));
            vkCmdResetQueryPool(c, queries, whole, 1);
            vkCmdBindDescriptorSets(c, VK_PIPELINE_BIND_POINT_GRAPHICS, layout, 0, 1, &sets[whole],
                                    0, 0);
            VkRenderingInfo rendering = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                         .layerCount = 4};
            vkCmdBeginQuery(c, queries, whole, VK_QUERY_CONTROL_PRECISE_BIT);
            vkCmdBeginRendering(c, &rendering);
            if (whole) {
                VkViewport v = {0, 0, 16384, 16384, 0, 1};
                VkRect2D s = {{0, 0}, {16384, 16384}};
                struct { uint32_t seed; float size; uint32_t views; float hidden; } p = {1, 1, 1, 1};
                vkCmdSetViewportWithCount(c, 1, &v);
                vkCmdSetScissorWithCount(c, 1, &s);
                vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS,
                                  pipelines[TRIANGLES][multisampled]);
                vkCmdPushConstants(c, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, 16, &p);
                vkCmdDraw(c, 3, 1, 0, 0);
            }
            for (uint32_t i = 0; i < draw_count; i++) {
                const struct draw *d = &draws[i];
                if (i == second) {
                    vkCmdEndRendering(c);
                    vkCmdBeginRendering(c, &rendering);
                }
                struct { uint32_t seed; float size; uint32_t views; float hidden; } p = {
                    d->seed, d->size, d->views, 0};
                vkCmdSetViewportWithCount(c, d->views, d->viewport);
                vkCmdSetScissorWithCount(c, d->views, d->scissor);
                vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS,
                                  pipelines[d->kind][multisampled]);
                vkCmdPushConstants(c, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, 16, &p);
                if (d->indirect)
                    vkCmdDrawIndirect(c, indirect, i * sizeof(*arguments), 1, 0);
                else
                    vkCmdDraw(c, d->vertices, d->instances, 0, 0);
            }
            vkCmdEndRendering(c);
            vkCmdEndQuery(c, queries, whole);
            CHECK(vkEndCommandBuffer(c));
        }
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 2,
                               .pCommandBuffers = commands};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));
        uint64_t visible[2];
        CHECK(vkGetQueryPoolResults(device, queries, 0, 2, 16, visible, 8, VK_QUERY_RESULT_64_BIT));
        samples += visible[1];
        uint32_t differ = 0;
        for (uint32_t i = 0; i < BYTES / 4; i++) differ += counts[0][i] != counts[1][i];
        if ((differ || visible[0] != visible[1]) && wrong++ < 10) {
            printf("pass %d: %u counters differ, samples %llu of %llu, area %ux%u, 4x %d, kinds", pass,
                   differ, (unsigned long long)visible[0], (unsigned long long)visible[1],
                   area.extent.width, area.extent.height, multisampled);
            for (uint32_t i = 0; i < draw_count; i++) printf(" %d", draws[i].kind);
            printf("\n");
        }
    }
    /* The render area doesn't have to start at 0: all of it is drawn. */
    {
        const VkRect2D area = {{100, 50}, {2000, 2500}};
        VkCommandBuffer c = commands[0];
        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        VkRenderingInfo rendering = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                     .layerCount = 4};
        VkViewport v = {0, 0, 4096, 4096, 0, 1};
        VkRect2D s = {{0, 0}, {4096, 4096}};
        struct { uint32_t seed; float size; uint32_t views; float hidden; } p = {1, 1, 1, -1};
        CHECK(vkResetCommandPool(device, pool, 0));
        CHECK(vkBeginCommandBuffer(c, &begin));
        vkCmdResetQueryPool(c, queries, 0, 1);
        vkCmdBindDescriptorSets(c, VK_PIPELINE_BIND_POINT_GRAPHICS, layout, 0, 1, sets, 0, 0);
        vkCmdBeginRendering(c, &rendering);
        vkCmdBeginQuery(c, queries, 0, VK_QUERY_CONTROL_PRECISE_BIT);
        vkCmdSetViewportWithCount(c, 1, &v);
        vkCmdSetScissorWithCount(c, 1, &s);
        vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS, pipelines[TRIANGLES][0]);
        vkCmdPushConstants(c, layout, VK_SHADER_STAGE_VERTEX_BIT, 0, 16, &p);
        vkCmdDraw(c, 3, 1, 0, 0);
        vkCmdEndQuery(c, queries, 0);
        vkCmdEndRendering(c);
        CHECK(vkEndCommandBuffer(c));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &c};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));
        uint64_t visible;
        CHECK(vkGetQueryPoolResults(device, queries, 0, 1, 8, &visible, 8, VK_QUERY_RESULT_64_BIT));
        if (visible != 2000 * 2500) {
            printf("offset area: %llu samples of %d\n", (unsigned long long)visible, 2000 * 2500);
            wrong++;
        }
    }
    vkDestroyDevice(device, 0);
    printf("passes=%d samples=%llu wrong=%d\n", passes, (unsigned long long)samples, wrong);
    return wrong != 0;
}
