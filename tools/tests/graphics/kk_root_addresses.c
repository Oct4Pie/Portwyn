/* Shaders that read through addresses in the push constants get the right
 * words, whatever changes between draws: some of the addresses, the pipeline,
 * its layout or its sets. Prints "wrong=N".
 * kk_root_addresses SHADER_DIR ROUNDS SEED */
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
#define DRAWS (SIZE * SIZE)
#define BUFFERS 40
#define WORDS 256
/* No set, set 0, set 14 of 15, and a vertex library without sets linked to a
 * fragment library with 15. */
#define LAYOUTS 4
#define TABLES 4

struct push {
    uint64_t a[14], b, c, late;
    uint32_t index;
    int32_t back;
};

static VkPhysicalDevice physical;
static VkDevice device;
static uint64_t address[BUFFERS];
static uint32_t *words[BUFFERS], *table[TABLES];

static uint64_t state;
static uint32_t rnd(uint32_t n) {
    state = state * 6364136223846793005ull + 1442695040888963407ull;
    return (uint32_t)(state >> 33) % n;
}

static VkBuffer make_buffer(VkDeviceSize size, void **map) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
                               .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                                        VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                                        VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT};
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
    VkMemoryAllocateFlagsInfo flags = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, 0,
                                       VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &flags, need.size,
                                     type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, map));
    return buffer;
}

static uint64_t address_of(VkBuffer buffer) {
    VkBufferDeviceAddressInfo info = {VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, 0, buffer};
    return vkGetBufferDeviceAddress(device, &info);
}

static VkShaderModule load(const char *dir, const char *stage, int layout) {
    static uint32_t code[16384];
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s%d.spv", dir, stage, layout);
    FILE *f = fopen(path, "rb");
    if (!f) exit(255);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

/* What the shader reads at an address: a null address reads zero. */
static uint32_t at(uint64_t base, int64_t word) {
    if (!base) return 0;
    for (int i = 0; i < BUFFERS; i++) {
        int64_t n = ((int64_t)(base - address[i])) / 4 + word;
        if (base >= address[i] && base < address[i] + WORDS * 4) return words[i][n];
    }
    exit(254);
}

static uint32_t byte_at(uint64_t base, uint32_t i) {
    const uint64_t a = base + i;
    return base ? at(a & ~3ull, 0) >> (a & 3) * 8 & 255 : 0;
}

static uint32_t gather(const struct push *p, int first, int sets, int bound) {
    uint32_t sum = at(p->a[first], 3) + 3 * at(p->a[first + 2], p->index) +
                   5 * at(p->a[first + 4], p->back);
    for (uint32_t i = 0; i < (p->index & 3) + 1; i++) sum += 7 * at(p->a[first + 6], i * 4 + 1);
    sum += 11 * byte_at(p->b, 2) + 43 * byte_at(p->b, p->index & 15);
    uint32_t row = (p->index & 7) * 4;
    sum += at(p->c, row) + 13 * at(p->c, row + 1) + 17 * at(p->c, row + 2) + 19 * at(p->c, row + 3);
    sum += 37 * at(p->a[first + 3], p->back) + 41 * at(p->a[first + 5], p->index);
    sum += 23 * at(p->late, 2) + 29 * at(p->a[first + 1], 40);
    if (sets) sum += 31 * table[bound][first];
    return sum;
}

/* An address inside a buffer that leaves room for every index on both sides. */
static uint64_t pick(int align) {
    if (align == 4 && !rnd(12)) return 0;
    return address[rnd(BUFFERS)] + (32 + rnd(64) / (align / 4) * (align / 4)) * 4;
}

static void change(struct push *p, int all) {
    for (int i = 0; i < 14; i++)
        if (all || !rnd(6)) p->a[i] = pick(4);
    if (all || !rnd(4)) p->b = pick(4), p->b += p->b ? rnd(4) : 0;
    if (all || !rnd(4)) p->c = pick(16);
    if (all || !rnd(4)) p->late = pick(4);
    if (all || !rnd(2)) p->index = rnd(32), p->back = (int)rnd(48) - 24;
}

int main(int argc, char **argv) {
    if (argc != 4) return 255;
    const int rounds = atoi(argv[2]);
    state = strtoull(argv[3], 0, 0) * 2 + 1;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&ii, 0, &instance));
    uint32_t one = 1;
    CHECK(vkEnumeratePhysicalDevices(instance, &one, &physical));
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT libraries = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT, 0, 1};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &libraries, .dynamicRendering = 1, .synchronization2 = 1};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
                                            &f13, .bufferDeviceAddress = 1,
                                            .storageBuffer8BitAccess = 1, .scalarBlockLayout = 1};
    VkPhysicalDeviceFeatures2 features = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, &f12,
                                          {.robustBufferAccess = 1, .shaderInt64 = 1}};
    float priority = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1,
                                  .pQueuePriorities = &priority};
    const char *extensions[] = {VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME,
                                VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &features,
                             .queueCreateInfoCount = 1, .pQueueCreateInfos = &qi,
                             .enabledExtensionCount = 2, .ppEnabledExtensionNames = extensions};
    CHECK(vkCreateDevice(physical, &di, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    for (int i = 0; i < BUFFERS; i++) {
        address[i] = address_of(make_buffer(WORDS * 4, (void **)&words[i]));
        for (int j = 0; j < WORDS; j++) words[i][j] = rnd(1u << 30);
    }
    uint32_t *result, *computed;
    VkBuffer image_out = make_buffer(DRAWS * 8, (void **)&result);
    uint64_t compute_out = address_of(make_buffer(DRAWS * 8, (void **)&computed));

    VkDescriptorSetLayoutBinding binding = {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1,
                                            VK_SHADER_STAGE_ALL};
    VkDescriptorSetLayoutCreateInfo si = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0,
                                          1, &binding};
    VkDescriptorSetLayout set_layout, sets15[15];
    CHECK(vkCreateDescriptorSetLayout(device, &si, 0, &set_layout));
    for (int i = 0; i < 15; i++) sets15[i] = set_layout;
    VkDescriptorPoolSize size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, TABLES};
    VkDescriptorPoolCreateInfo pi = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = TABLES,
                                     .poolSizeCount = 1, .pPoolSizes = &size};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pi, 0, &pool));
    VkDescriptorSet sets[TABLES];
    VkDescriptorSetAllocateInfo ai = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0, pool, TABLES,
                                      sets15};
    CHECK(vkAllocateDescriptorSets(device, &ai, sets));
    for (int i = 0; i < TABLES; i++) {
        VkDescriptorBufferInfo bi = {make_buffer(64, (void **)&table[i]), 0, VK_WHOLE_SIZE};
        for (int j = 0; j < 16; j++) table[i][j] = rnd(1u << 30);
        VkWriteDescriptorSet w = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = sets[i],
                                  .descriptorCount = 1,
                                  .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                                  .pBufferInfo = &bi};
        vkUpdateDescriptorSets(device, 1, &w, 0, 0);
    }

    VkPipelineLayout layouts[LAYOUTS];
    VkPipeline graphics[LAYOUTS], compute[LAYOUTS];
    for (int l = 0; l < LAYOUTS; l++) {
        VkPushConstantRange range = {VK_SHADER_STAGE_ALL, 0, sizeof(struct push)};
        VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0,
                                         l == 3 ? VK_PIPELINE_LAYOUT_CREATE_INDEPENDENT_SETS_BIT_EXT
                                                : 0,
                                         l > 1 ? 15 : l, sets15, 1, &range};
        CHECK(vkCreatePipelineLayout(device, &li, 0, &layouts[l]));
        VkPipelineShaderStageCreateInfo stages[3] = {
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT,
             load(argv[1], "vert", l == 3 ? 0 : l), "main"},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT,
             load(argv[1], "frag", l == 3 ? 2 : l), "main"},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_COMPUTE_BIT,
             load(argv[1], "comp", l == 3 ? 2 : l), "main"}};
        VkPipelineVertexInputStateCreateInfo input = {
            VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        VkPipelineInputAssemblyStateCreateInfo assembly = {
            VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, 0, 0,
            VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP};
        VkViewport view = {0, 0, SIZE, SIZE, 0, 1};
        VkRect2D scissor = {{0, 0}, {SIZE, SIZE}};
        VkPipelineViewportStateCreateInfo views = {
            VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &view, 1, &scissor};
        VkPipelineRasterizationStateCreateInfo raster = {
            VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
        VkPipelineMultisampleStateCreateInfo samples = {
            VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, .rasterizationSamples = 1};
        VkPipelineColorBlendAttachmentState write = {.colorWriteMask = 15};
        VkPipelineColorBlendStateCreateInfo blend = {
            VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
            .pAttachments = &write};
        VkFormat format = VK_FORMAT_R32G32_UINT;
        VkPipelineRenderingCreateInfo rendering = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                                   .colorAttachmentCount = 1,
                                                   .pColorAttachmentFormats = &format};
        VkGraphicsPipelineCreateInfo gi = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                           &rendering, 0, 2, stages, &input, &assembly, 0, &views,
                                           &raster, &samples, 0, &blend, 0, layouts[l]};
        VkPipeline parts[2];
        VkPipelineLibraryCreateInfoKHR link = {VK_STRUCTURE_TYPE_PIPELINE_LIBRARY_CREATE_INFO_KHR, 0,
                                               2, parts};
        if (l == 3) {
            VkGraphicsPipelineLibraryCreateInfoEXT part = {
                VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_LIBRARY_CREATE_INFO_EXT, &rendering,
                VK_GRAPHICS_PIPELINE_LIBRARY_VERTEX_INPUT_INTERFACE_BIT_EXT |
                    VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT};
            li.setLayoutCount = 0;
            VkGraphicsPipelineCreateInfo half = gi;
            half.pNext = &part;
            half.flags = VK_PIPELINE_CREATE_LIBRARY_BIT_KHR;
            half.stageCount = 1;
            CHECK(vkCreatePipelineLayout(device, &li, 0, &half.layout));
            CHECK(vkCreateGraphicsPipelines(device, 0, 1, &half, 0, &parts[0]));
            part.flags = VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_SHADER_BIT_EXT |
                         VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_OUTPUT_INTERFACE_BIT_EXT;
            half.pStages = &stages[1];
            half.layout = layouts[l];
            CHECK(vkCreateGraphicsPipelines(device, 0, 1, &half, 0, &parts[1]));
            gi = (VkGraphicsPipelineCreateInfo){VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                                &link, .layout = layouts[l]};
        }
        CHECK(vkCreateGraphicsPipelines(device, 0, 1, &gi, 0, &graphics[l]));
        VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, 0, 0,
                                          stages[2], layouts[l]};
        CHECK(vkCreateComputePipelines(device, 0, 1, &ci, 0, &compute[l]));
    }

    VkImageCreateInfo ici = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
                             .format = VK_FORMAT_R32G32_UINT, .extent = {SIZE, SIZE, 1},
                             .mipLevels = 1, .arrayLayers = 1, .samples = 1,
                             .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                                      VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    VkImage image;
    CHECK(vkCreateImage(device, &ici, 0, &image));
    VkMemoryRequirements need;
    vkGetImageMemoryRequirements(device, image, &need);
    VkMemoryAllocateInfo mi = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size,
                               (uint32_t)__builtin_ctz(need.memoryTypeBits)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &mi, 0, &memory));
    CHECK(vkBindImageMemory(device, image, memory, 0));
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
                                .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = VK_FORMAT_R32G32_UINT,
                                .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &vi, 0, &view));

    VkCommandPoolCreateInfo cpi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                   .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool commands;
    CHECK(vkCreateCommandPool(device, &cpi, 0, &commands));
    VkCommandBufferAllocateInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, commands,
                                       VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer cb;
    CHECK(vkAllocateCommandBuffers(device, &cbi, &cb));

    static uint32_t expect[2][DRAWS][2];
    unsigned wrong = 0;
    for (int round = 0; round < rounds; round++) {
        VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(cb, &bi));
        VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                                   VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
        for (int kind = 0; kind < 2; kind++) {
            const VkPipelineBindPoint point =
                kind ? VK_PIPELINE_BIND_POINT_COMPUTE : VK_PIPELINE_BIND_POINT_GRAPHICS;
            if (!kind) {
                VkImageMemoryBarrier to = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0,
                                           VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
                                           VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0,
                                           image, vi.subresourceRange};
                vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                     VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &to);
                VkRenderingAttachmentInfo color = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
                                                   .imageView = view,
                                                   .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
                                                   .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR};
                VkRenderingInfo ri = {VK_STRUCTURE_TYPE_RENDERING_INFO, 0, 0,
                                      {{0, 0}, {SIZE, SIZE}}, 1, 0, 1, &color};
                vkCmdBeginRendering(cb, &ri);
            }
            struct push p;
            int layout = -1, bound = 0;
            for (int d = 0; d < DRAWS; d++) {
                const struct push before = layout < 0 ? (struct push){{0}} : p;
                const int fresh = layout < 0 || !rnd(8);
                if (fresh) {
                    layout = rnd(LAYOUTS);
                    vkCmdBindPipeline(cb, point, kind ? compute[layout] : graphics[layout]);
                }
                change(&p, fresh);
                if (kind) p.a[13] = compute_out + d * 8;
                if (layout && (fresh || !rnd(5))) {
                    bound = rnd(TABLES);
                    vkCmdBindDescriptorSets(cb, point, layouts[layout], layout > 1 ? 14 : 0, 1,
                                            &sets[bound], 0, 0);
                }
                if (fresh) {
                    vkCmdPushConstants(cb, layouts[layout], VK_SHADER_STAGE_ALL, 0, sizeof(p), &p);
                } else {
                    for (uint32_t i = 0; i < sizeof(p); i += 8)
                        if (memcmp((char *)&p + i, (const char *)&before + i, 8))
                            vkCmdPushConstants(cb, layouts[layout], VK_SHADER_STAGE_ALL, i, 8,
                                               (char *)&p + i);
                }
                if (kind) {
                    vkCmdDispatch(cb, 1, 1, 1);
                    expect[1][d][0] = gather(&p, 0, layout, bound);
                    expect[1][d][1] = gather(&p, 5, layout, bound);
                    continue;
                }
                VkRect2D pixel = {{d % SIZE, d / SIZE}, {1, 1}};
                if (!rnd(40)) {
                    VkClearAttachment clear = {VK_IMAGE_ASPECT_COLOR_BIT, 0};
                    VkClearRect rect = {pixel, 0, 1};
                    vkCmdClearAttachments(cb, 1, &clear, 1, &rect);
                }
                vkCmdDraw(cb, 4, 1, 0, d);
                expect[0][d][0] = gather(&p, 0, layout && layout < 3, bound);
                expect[0][d][1] = gather(&p, 7, layout, bound);
            }
            if (!kind) vkCmdEndRendering(cb);
            vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                 VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &barrier, 0, 0, 0, 0);
        }
        VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                                  .imageExtent = {SIZE, SIZE, 1}};
        vkCmdCopyImageToBuffer(cb, image, VK_IMAGE_LAYOUT_GENERAL, image_out, 1, &copy);
        CHECK(vkEndCommandBuffer(cb));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &cb};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));
        for (int kind = 0; kind < 2; kind++)
            for (int d = 0; d < DRAWS; d++) {
                const uint32_t *got = (kind ? computed : result) + d * 2;
                if (memcmp(got, expect[kind][d], 8) && wrong++ < 8)
                    printf("round %d %s %d: %08x %08x, not %08x %08x\n", round,
                           kind ? "dispatch" : "draw", d, got[0], got[1], expect[kind][d][0],
                           expect[kind][d][1]);
            }
    }
    printf("checks=%d wrong=%u\n", rounds * DRAWS * 4, wrong);
    return 0;
}
