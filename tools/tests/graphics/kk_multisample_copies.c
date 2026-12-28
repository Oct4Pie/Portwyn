/* Copies between multisampled images with a different value in every sample:
 * formats of the same size, and one plane of depth and stencil.
 * kk_multisample_copies COUNT VERT COLOR FLOAT UINT DEPTH READ READ_UINT (SPIR-V
 * files); exits with 1 if anything is wrong. */
#include <stdbool.h>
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
#define UPDATE_WORDS 1024
#define RESULT_WORDS (1u << 20)

static VkDevice device;
static VkPhysicalDevice physical;
static VkQueue queue;
static VkCommandBuffer command;
static VkPipelineLayout layout;
static VkShaderModule modules[7];
enum { VERT, COLOR, FLOAT, UINT, DEPTH, READ, READ_UINT };

static uint32_t random_state;
static uint32_t rnd(uint32_t n) {
    random_state = random_state * 1664525 + 1013904223;
    return (random_state >> 8) % n;
}

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

static void barrier(void) {
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
}

struct format {
    VkFormat format;
    int shader, read;
    bool bytes;
};
static const struct format formats[] = {{VK_FORMAT_R8G8B8A8_UNORM, COLOR, READ, true},
                                        {VK_FORMAT_R32_SFLOAT, FLOAT, READ, false},
                                        {VK_FORMAT_R32_UINT, UINT, READ_UINT, false}};
static const struct format planes = {VK_FORMAT_D32_SFLOAT_S8_UINT, DEPTH, READ, false};

struct image {
    VkImage image;
    VkDeviceMemory memory;
    const struct format *format;
    uint32_t seed, stencil;
    VkImageView views[8];
    int view_count;
};
#define ASPECTS(i)                                                                                 \
    ((i)->format == &planes ? VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT              \
                            : VK_IMAGE_ASPECT_COLOR_BIT)

static uint32_t width, height, layers, samples;
static VkPipeline pipelines[8];
static int pipeline_count;
static VkDescriptorPool descriptors;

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

static VkImageView view(struct image *i, VkImageViewType type, VkImageAspectFlags aspects,
                        uint32_t layer, uint32_t count) {
    VkImageViewCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = i->image,
                                  .viewType = type, .format = i->format->format,
                                  .subresourceRange = {aspects, 0, 1, layer, count}};
    CHECK(vkCreateImageView(device, &info, 0, &i->views[i->view_count]));
    return i->views[i->view_count++];
}

/* Records a draw per layer that writes every sample. */
static struct image create(const struct format *format, bool views_allowed) {
    struct image i = {.format = format, .seed = rnd(64), .stencil = 1 + rnd(255)};
    const bool depth = format == &planes;
    VkImageCreateInfo info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0, views_allowed ? VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT
                                                              : 0,
        VK_IMAGE_TYPE_2D, format->format, {width, height, 1}, 1, layers,
        (VkSampleCountFlagBits)samples, VK_IMAGE_TILING_OPTIMAL,
        VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT |
            VK_IMAGE_USAGE_SAMPLED_BIT |
            (depth ? VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
                   : VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT)};
    CHECK(vkCreateImage(device, &info, 0, &i.image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, i.image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    CHECK(vkAllocateMemory(device, &allocate, 0, &i.memory));
    CHECK(vkBindImageMemory(device, i.image, i.memory, 0));

    VkPipelineShaderStageCreateInfo stages[2] = {
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT,
         modules[VERT], "main"},
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT,
         modules[format->shader], "main"}};
    VkPipelineVertexInputStateCreateInfo input = {
        VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkViewport viewport = {0, 0, width, height, 0, 1};
    VkRect2D area = {{0, 0}, {width, height}};
    VkPipelineViewportStateCreateInfo viewports = {
        VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1, &area};
    VkPipelineRasterizationStateCreateInfo raster = {
        VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
    VkPipelineMultisampleStateCreateInfo multisample = {
        VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = (VkSampleCountFlagBits)samples};
    VkPipelineDepthStencilStateCreateInfo test = {
        VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, .depthTestEnable = depth,
        .depthWriteEnable = depth, .depthCompareOp = VK_COMPARE_OP_ALWAYS};
    VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {
        VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = !depth,
        .pAttachments = &write};
    VkPipelineRenderingCreateInfo rendering = {
        VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, .colorAttachmentCount = !depth,
        .pColorAttachmentFormats = &format->format,
        .depthAttachmentFormat = depth ? format->format : VK_FORMAT_UNDEFINED,
        .stencilAttachmentFormat = depth ? format->format : VK_FORMAT_UNDEFINED};
    VkGraphicsPipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering, .stageCount = 2,
        .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pViewportState = &viewports, .pRasterizationState = &raster,
        .pMultisampleState = &multisample, .pDepthStencilState = &test, .pColorBlendState = &blend,
        .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateGraphicsPipelines(device, 0, 1, &pipeline_info, 0, &pipeline));
    pipelines[pipeline_count++] = pipeline;

    VkImageMemoryBarrier general = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, i.image,
        {ASPECTS(&i), 0, 1, 0, layers}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &general);
    for (uint32_t l = 0; l < layers; l++) {
        VkRenderingAttachmentInfo target = {
            VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
            .imageView = view(&i, VK_IMAGE_VIEW_TYPE_2D, ASPECTS(&i), l, 1),
            .imageLayout = VK_IMAGE_LAYOUT_GENERAL, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
            .clearValue.depthStencil = {0, i.stencil}};
        VkRenderingInfo pass = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
                                .layerCount = 1, .colorAttachmentCount = !depth,
                                .pColorAttachments = &target,
                                .pDepthAttachment = depth ? &target : 0,
                                .pStencilAttachment = depth ? &target : 0};
        vkCmdBeginRendering(command, &pass);
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        uint32_t push[2] = {i.seed, l};
        vkCmdPushConstants(command, layout, VK_SHADER_STAGE_ALL, 0, sizeof(push), push);
        vkCmdDraw(command, 3, 1, 0, 0);
        vkCmdEndRendering(command);
    }
    return i;
}

static void read_back(struct image *i, bool stencil, VkSampler sampler, VkBuffer buffer,
                      const VkPipeline *readers, VkDescriptorSetLayout set_layout, uint32_t first) {
    VkDescriptorSetAllocateInfo info = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                        descriptors, 1, &set_layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &info, &set));
    const VkImageAspectFlags aspects = i->format != &planes ? VK_IMAGE_ASPECT_COLOR_BIT
                                       : stencil            ? VK_IMAGE_ASPECT_STENCIL_BIT
                                                            : VK_IMAGE_ASPECT_DEPTH_BIT;
    VkDescriptorImageInfo image = {
        sampler, view(i, VK_IMAGE_VIEW_TYPE_2D_ARRAY, aspects, 0, layers), VK_IMAGE_LAYOUT_GENERAL};
    VkDescriptorBufferInfo result = {buffer, 0, VK_WHOLE_SIZE};
    VkWriteDescriptorSet writes[2] = {
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 0, 0, 1,
         VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &image},
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 1, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
         0, &result}};
    vkUpdateDescriptorSets(device, 2, writes, 0, 0);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE,
                      readers[(stencil ? READ_UINT : i->format->read) - READ]);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
    uint32_t push[2] = {first, i->format->bytes};
    vkCmdPushConstants(command, layout, VK_SHADER_STAGE_ALL, 0, sizeof(push), push);
    vkCmdDispatch(command, (width + 7) / 8, (height + 7) / 8, layers);
}

/* What the fragment shader wrote */
static uint32_t written(const struct image *i, uint32_t x, uint32_t y, uint32_t s, uint32_t l) {
    uint32_t v = (x | y << 6 | s << 12 | l << 15 | i->seed << 17) * 2654435761u & 0xbfffffffu;
    if (i->format != &planes) return v;
    float depth = (float)(v >> 8) / 16777216.0f;
    memcpy(&v, &depth, sizeof(v));
    return v;
}

int main(int argc, char **argv) {
    if (argc != 9) return 255;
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
    VkPhysicalDeviceFeatures features = {.sampleRateShading = VK_TRUE};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                                      .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    for (int i = 0; i < 7; i++) modules[i] = load(argv[2 + i]);

    VkDescriptorSetLayoutBinding bindings[2] = {
        {0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutCreateInfo set_info = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0, 2, bindings};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, 0, &set_layout));
    VkPushConstantRange push = {VK_SHADER_STAGE_ALL, 0, 8};
    VkPipelineLayoutCreateInfo layout_info = {
        VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0, 0, 1, &set_layout, 1, &push};
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkPipeline readers[2];
    for (int i = 0; i < 2; i++) {
        VkComputePipelineCreateInfo info = {
            VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = layout,
            .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                      VK_SHADER_STAGE_COMPUTE_BIT, modules[READ + i], "main"}};
        CHECK(vkCreateComputePipelines(device, 0, 1, &info, 0, &readers[i]));
    }
    VkDescriptorPoolSize sizes[2] = {{VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 4},
                                     {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 4}};
    VkDescriptorPoolCreateInfo descriptor_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0,
                                                  0, 4, 2, sizes};
    CHECK(vkCreateDescriptorPool(device, &descriptor_info, 0, &descriptors));
    VkSamplerCreateInfo sampler_info = {VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO};
    VkSampler sampler;
    CHECK(vkCreateSampler(device, &sampler_info, 0, &sampler));
    const uint32_t update_at = RESULT_WORDS * 4;
    VkBufferCreateInfo buffer_info = {
        VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = update_at + UPDATE_WORDS * 4,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT};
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
    uint32_t *data;
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&data));
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
                                         VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
    VkPhysicalDeviceProperties properties;
    vkGetPhysicalDeviceProperties(physical, &properties);
    const VkSampleCountFlags supported = properties.limits.framebufferColorSampleCounts &
                                         properties.limits.framebufferDepthSampleCounts;

    static uint32_t update[UPDATE_WORDS];
    memset(update, 0x11, sizeof(update));
    int cases[3] = {0}, wrong[3] = {0}, overwritten = 0;
    static const char *const kinds[3] = {"same format", "format change", "one plane"};
    const int count = atoi(argv[1]);
    for (int c = 0; c < count; c++) {
        random_state = (c + 1) * 2654435761u;
        do
            samples = 2u << rnd(3);
        while (!(supported & samples));
        width = 1 + rnd(48), height = 1 + rnd(48), layers = 1 + rnd(3);
        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(command, &begin));
        const bool depth = rnd(3) == 0;
        const struct format *format = depth ? &planes : &formats[rnd(COUNT(formats))];
        struct image images[2] = {create(format, rnd(2) && !depth)};
        if (!depth) format = &formats[rnd(COUNT(formats))];
        images[1] = create(format, rnd(2) && !depth);
        barrier();

        VkImageAspectFlags aspects = ASPECTS(&images[0]);
        if (depth) aspects = (VkImageAspectFlags[]){2, 4, 6}[rnd(3)];
        const uint32_t w = 1 + rnd(width), h = 1 + rnd(height), z = 1 + rnd(layers);
        const uint32_t at[2][3] = {{rnd(width - w + 1), rnd(height - h + 1), rnd(layers - z + 1)},
                                   {rnd(width - w + 1), rnd(height - h + 1), rnd(layers - z + 1)}};
        VkImageCopy region = {{aspects, 0, at[0][2], z}, {at[0][0], at[0][1], 0},
                              {aspects, 0, at[1][2], z}, {at[1][0], at[1][1], 0}, {w, h, 1}};
        vkCmdCopyImage(command, images[0].image, VK_IMAGE_LAYOUT_GENERAL, images[1].image,
                       VK_IMAGE_LAYOUT_GENERAL, 1, &region);
        vkCmdUpdateBuffer(command, buffer, update_at, sizeof(update), update);
        barrier();
        const uint32_t words = width * height * layers * samples;
        read_back(&images[1], false, sampler, buffer, readers, set_layout, 0);
        if (depth) read_back(&images[1], true, sampler, buffer, readers, set_layout, words);
        barrier();
        CHECK(vkEndCommandBuffer(command));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &command};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));

        uint32_t bad = 0, *result = data;
        for (int p = 0; p <= depth; p++)
            for (uint32_t l = 0; l < layers; l++)
                for (uint32_t y = 0; y < height; y++)
                    for (uint32_t x = 0; x < width; x++)
                        for (uint32_t s = 0; s < samples; s++) {
                            const uint32_t dx = x - at[1][0], dy = y - at[1][1], dl = l - at[1][2];
                            const bool copied = dx < w && dy < h && dl < z &&
                                                (!depth || aspects & (p ? 4 : 2));
                            const struct image *from = &images[!copied];
                            const uint32_t expected =
                                p        ? from->stencil
                                : copied ? written(from, at[0][0] + dx, at[0][1] + dy, s,
                                                   at[0][2] + dl)
                                         : written(from, x, y, s, l);
                            bad += *result++ != expected;
                        }
        const bool spoiled = memcmp(data + RESULT_WORDS, update, sizeof(update)) != 0;
        const int kind = depth && aspects != 6 ? 2 : images[0].format != images[1].format;
        cases[kind]++;
        wrong[kind] += bad || spoiled;
        overwritten += spoiled;
        CHECK(vkResetDescriptorPool(device, descriptors, 0));
        while (pipeline_count) vkDestroyPipeline(device, pipelines[--pipeline_count], 0);
        for (int i = 0; i < 2; i++) {
            for (int v = 0; v < images[i].view_count; v++)
                vkDestroyImageView(device, images[i].views[v], 0);
            vkDestroyImage(device, images[i].image, 0);
            vkFreeMemory(device, images[i].memory, 0);
        }
    }
    int total = 0;
    for (int k = 0; k < 3; k++) {
        printf("%s: %d of %d wrong\n", kinds[k], wrong[k], cases[k]);
        total += wrong[k];
    }
    printf("cases=%d wrong=%d overwritten=%d\n", count, total, overwritten);
    return total != 0;
}
