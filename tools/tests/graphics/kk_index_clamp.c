/* Indirect indexed list draws with index ranges that are not a multiple of 4.
 * kk_index_clamp FIRST LAST SAMPLES VERT.spv FRAG.spv prints one picture hash and
 * the occlusion counts per seed and submit. Each command buffer is submitted
 * three times, with other draw arguments every time.
 * The memory past the range holds other valid indices, so a read past it changes
 * the picture. A primitive that crosses the end has one instance: the clamp draws
 * it after all others, which the depth test would show.
 * Every seed gets its own device; the driver leaves the clamp path for good
 * after a primitive crossed the end of a range.
 * kk_index_clamp stop SAMPLES VERT.spv FRAG.spv records each draw of `stops` on
 * one device, then waits until the driver prints its counters. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <vulkan/vulkan.h>
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s %d\n", #x, r_);                                                             \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)
#define TYPE(n) .sType = VK_STRUCTURE_TYPE_##n
enum { W = 128 };
/* 31 indices. Only the fifth draw has a primitive across the end. */
static const VkDrawIndexedIndirectCommand stops[] = {
    {36, 1, 1, 3, 0}, {32, 1, 0, 5, 0},  {6, 1, 40, 0, 0},
    {33, 0, 0, 7, 0}, {33, 1, 0, 11, 0}, {30, 2, 0, 9, 0},
};
static VkDevice d; /* device */
static VkPhysicalDevice p;
static uint32_t R;
static int over, strad;
static uint32_t rnd(uint32_t n) {
    R = R * 1664525u + 1013904223u;
    return (R >> 12) % n;
}
static VkShaderModule shader_module(const char *f) {
    static uint32_t b[1 << 14];
    FILE *q = fopen(f, "rb");
    size_t n = fread(b, 1, sizeof b, q);
    fclose(q);
    VkShaderModule m;
    CHECK(vkCreateShaderModule(
        d, &(VkShaderModuleCreateInfo){TYPE(SHADER_MODULE_CREATE_INFO), .codeSize = n, .pCode = b},
        0, &m));
    return m;
}
static uint32_t memory_type(uint32_t bits, int host) {
    VkPhysicalDeviceMemoryProperties m;
    vkGetPhysicalDeviceMemoryProperties(p, &m);
    for (uint32_t i = 0; i < m.memoryTypeCount; i++)
        if (bits >> i & 1 && (!host || (m.memoryTypes[i].propertyFlags & 6) == 6)) return i;
    exit(2);
}
static VkBuffer mapped_buffer(size_t n, VkBufferUsageFlags u, void **map) {
    VkBuffer b;
    CHECK(vkCreateBuffer(d, &(VkBufferCreateInfo){TYPE(BUFFER_CREATE_INFO), .size = n, .usage = u},
                         0, &b));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(d, b, &r);
    VkDeviceMemory m;
    CHECK(vkAllocateMemory(
        d,
        &(VkMemoryAllocateInfo){TYPE(MEMORY_ALLOCATE_INFO), .allocationSize = r.size,
                                .memoryTypeIndex = memory_type(r.memoryTypeBits, 1)},
        0, &m));
    CHECK(vkBindBufferMemory(d, b, m, 0));
    CHECK(vkMapMemory(d, m, 0, n, 0, map));
    return b;
}
static void image(VkFormat format, int samples, VkImageUsageFlags usage, VkImageAspectFlags aspect,
                  VkImage *im, VkImageView *view) {
    CHECK(vkCreateImage(d,
                        &(VkImageCreateInfo){TYPE(IMAGE_CREATE_INFO), .imageType = 1,
                                             .format = format, .extent = {W, W, 1}, .mipLevels = 1,
                                             .arrayLayers = 1, .samples = samples, .usage = usage},
                        0, im));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(d, *im, &r);
    VkDeviceMemory m;
    CHECK(vkAllocateMemory(
        d,
        &(VkMemoryAllocateInfo){TYPE(MEMORY_ALLOCATE_INFO), .allocationSize = r.size,
                                .memoryTypeIndex = memory_type(r.memoryTypeBits, 0)},
        0, &m));
    CHECK(vkBindImageMemory(d, *im, m, 0));
    CHECK(vkCreateImageView(d,
                            &(VkImageViewCreateInfo){TYPE(IMAGE_VIEW_CREATE_INFO), .image = *im,
                                                     .viewType = 1, .format = format,
                                                     .subresourceRange = {aspect, 0, 1, 0, 1}},
                            0, view));
}
static void arguments(VkDrawIndexedIndirectCommand *dc, uint32_t nd, uint32_t nidx, uint32_t per) {
    for (uint32_t i = 0; i < nd; i++) {
        uint32_t first = rnd(nidx + 2), cnt = rnd(4) == 0 ? rnd(3) : rnd(nidx + 9);
        if (rnd(3) == 0) {
            first = rnd(3);
            cnt = first < nidx ? rnd(nidx - first + 1) : 0;
        }
        uint32_t left = first < nidx ? nidx - first : 0, inst = 1 + rnd(3);
        int crosses = cnt > left && left % per && cnt - left / per * per >= per;
        over += cnt > left;
        strad += crosses;
        if (crosses) inst = 1;
        dc[i] = (VkDrawIndexedIndirectCommand){cnt, inst, first, (int)rnd(50), rnd(4)};
    }
}
int main(int ac, char **av) {
    int stop = ac == 5 && !strcmp(av[1], "stop");
    if (ac != 6 && !stop) return 2;
    int first_seed = stop ? 0 : atoi(av[1]), last_seed = stop ? 1 : atoi(av[2]);
    int samples = atoi(av[ac - 3]), submits = stop ? 6 : 3;
    const char *pe = "VK_KHR_portability_enumeration";
    VkInstance in;
    CHECK(vkCreateInstance(
        &(VkInstanceCreateInfo){
            TYPE(INSTANCE_CREATE_INFO), .flags = 1,
            .pApplicationInfo =
                &(VkApplicationInfo){TYPE(APPLICATION_INFO), .apiVersion = VK_API_VERSION_1_3},
            .enabledExtensionCount = 1, .ppEnabledExtensionNames = &pe},
        0, &in));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(in, &n, &p);
    for (int seed = first_seed; seed < last_seed; seed++) {
        R = seed * 7919 + 1;
        const char *ex[] = {"VK_EXT_robustness2", "VK_KHR_maintenance5"};
        float one = 1;
        VkPhysicalDeviceVulkan13Features f13 = {TYPE(PHYSICAL_DEVICE_VULKAN_1_3_FEATURES),
                                                .dynamicRendering = 1, .synchronization2 = 1};
        VkPhysicalDeviceVulkan11Features f11 = {TYPE(PHYSICAL_DEVICE_VULKAN_1_1_FEATURES),
                                                .pNext = &f13, .shaderDrawParameters = 1};
        VkPhysicalDeviceMaintenance5FeaturesKHR m5 = {
            TYPE(PHYSICAL_DEVICE_MAINTENANCE_5_FEATURES_KHR), .pNext = &f11, .maintenance5 = 1};
        VkPhysicalDeviceRobustness2FeaturesEXT r2 = {
            TYPE(PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT), .pNext = &m5,
            .robustBufferAccess2 = 1};
        VkPhysicalDeviceFeatures2 ft = {TYPE(PHYSICAL_DEVICE_FEATURES_2), .pNext = &r2,
                                        .features = {.robustBufferAccess = 1,
                                                     .multiDrawIndirect = 1,
                                                     .drawIndirectFirstInstance = 1,
                                                     .fullDrawIndexUint32 = 1,
                                                     .occlusionQueryPrecise = 1}};
        CHECK(vkCreateDevice(
            p,
            &(VkDeviceCreateInfo){TYPE(DEVICE_CREATE_INFO), .pNext = &ft, .queueCreateInfoCount = 1,
                                  .pQueueCreateInfos =
                                      &(VkDeviceQueueCreateInfo){TYPE(DEVICE_QUEUE_CREATE_INFO),
                                                                 .queueCount = 1,
                                                                 .pQueuePriorities = &one},
                                  .enabledExtensionCount = 2, .ppEnabledExtensionNames = ex},
            0, &d));
        VkQueue q;
        vkGetDeviceQueue(d, 0, 0, &q);
        int u32 = rnd(4) == 0, lines = rnd(3) == 0, el = u32 ? 4 : 2;
        uint32_t nd = 1 + rnd(3), off = el * (1 + rnd(9)), nidx = 3 + rnd(40);
        uint32_t range = nidx * el;
        if (u32) {
            range += 2;
        } else if (!(off & 2) && !(range & 2))
            range -= 2, nidx--;
        if (stop) u32 = lines = 0, el = 2, nd = 1, off = 2, nidx = 31, range = 62;
        void *im, *am, *om;
        VkBuffer ib = mapped_buffer(4096, VK_BUFFER_USAGE_INDEX_BUFFER_BIT, &im),
                 ab = mapped_buffer(4096, VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT, &am),
                 ob = mapped_buffer(W * W * 4, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &om);
        for (int i = 0; i < 4096 / el; i++) {
            uint32_t v = rnd(3000);
            if (u32)
                ((uint32_t *)im)[i] = v;
            else
                ((uint16_t *)im)[i] = v;
        }
        VkDrawIndexedIndirectCommand *dc = am;
        VkImage im2, target = 0, depth;
        VkImageView iv, target_view = 0, depth_view;
        image(37, 1, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT, 1, &im2,
              &iv);
        if (samples > 1)
            image(37, samples, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, 1, &target, &target_view);
        image(126, samples, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 2, &depth, &depth_view);
        void *vm;
        VkBuffer vb = mapped_buffer(4 * 4096, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &vm);
        for (uint32_t i = 0; i < 4096; i++) ((uint32_t *)vm)[i] = i * 2654435761u;
        VkQueryPool queries;
        CHECK(vkCreateQueryPool(d,
                                &(VkQueryPoolCreateInfo){TYPE(QUERY_POOL_CREATE_INFO),
                                                         .queryType = VK_QUERY_TYPE_OCCLUSION,
                                                         .queryCount = 2},
                                0, &queries));
        VkPipelineLayout pl;
        CHECK(vkCreatePipelineLayout(
            d, &(VkPipelineLayoutCreateInfo){TYPE(PIPELINE_LAYOUT_CREATE_INFO)}, 0, &pl));
        VkFormat fm = 37;
        VkPipeline pp;
        VkPipelineShaderStageCreateInfo ss[2] = {
            {TYPE(PIPELINE_SHADER_STAGE_CREATE_INFO), .stage = 1,
             .module = shader_module(av[ac - 2]), .pName = "main"},
            {TYPE(PIPELINE_SHADER_STAGE_CREATE_INFO), .stage = 16,
             .module = shader_module(av[ac - 1]), .pName = "main"}};
        CHECK(vkCreateGraphicsPipelines(
            d, 0, 1,
            &(VkGraphicsPipelineCreateInfo){
                TYPE(GRAPHICS_PIPELINE_CREATE_INFO),
                .pNext = &(VkPipelineRenderingCreateInfo){TYPE(PIPELINE_RENDERING_CREATE_INFO),
                                                          .colorAttachmentCount = 1,
                                                          .pColorAttachmentFormats = &fm,
                                                          .depthAttachmentFormat = 126},
                .stageCount = 2, .pStages = ss,
                .pVertexInputState =
                    &(VkPipelineVertexInputStateCreateInfo){
                        TYPE(PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO),
                        .vertexBindingDescriptionCount = 1,
                        .pVertexBindingDescriptions = &(VkVertexInputBindingDescription){0, 4, 0},
                        .vertexAttributeDescriptionCount = 1,
                        .pVertexAttributeDescriptions =
                            &(VkVertexInputAttributeDescription){0, 0, VK_FORMAT_R32_UINT, 0}},
                .pDepthStencilState =
                    &(VkPipelineDepthStencilStateCreateInfo){
                        TYPE(PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO), .depthTestEnable = 1,
                        .depthWriteEnable = 1, .depthCompareOp = VK_COMPARE_OP_LESS},
                .pInputAssemblyState =
                    &(VkPipelineInputAssemblyStateCreateInfo){
                        TYPE(PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO), .topology = lines ? 1 : 3},
                .pViewportState =
                    &(VkPipelineViewportStateCreateInfo){
                        TYPE(PIPELINE_VIEWPORT_STATE_CREATE_INFO), .viewportCount = 1,
                        .pViewports = &(VkViewport){0, 0, W, W, 0, 1}, .scissorCount = 1,
                        .pScissors = &(VkRect2D){{0, 0}, {W, W}}},
                .pRasterizationState =
                    &(VkPipelineRasterizationStateCreateInfo){
                        TYPE(PIPELINE_RASTERIZATION_STATE_CREATE_INFO), .lineWidth = 1},
                .pMultisampleState =
                    &(VkPipelineMultisampleStateCreateInfo){
                        TYPE(PIPELINE_MULTISAMPLE_STATE_CREATE_INFO),
                        .rasterizationSamples = samples},
                .pColorBlendState =
                    &(VkPipelineColorBlendStateCreateInfo){
                        TYPE(PIPELINE_COLOR_BLEND_STATE_CREATE_INFO), .attachmentCount = 1,
                        .pAttachments =
                            &(VkPipelineColorBlendAttachmentState){1, 1, 1, 0, 1, 1, 0, 15}},
                .layout = pl},
            0, &pp));
        VkCommandPool cp;
        CHECK(vkCreateCommandPool(d, &(VkCommandPoolCreateInfo){TYPE(COMMAND_POOL_CREATE_INFO)}, 0,
                                  &cp));
        VkCommandBuffer cb;
        for (int submit = 0; submit < submits; submit++) {
            if (stop)
                dc[0] = stops[submit];
            else
                arguments(dc, nd, nidx, lines ? 2 : 3);
            if (submit && !stop) goto submit_again;
            CHECK(vkAllocateCommandBuffers(
                d,
                &(VkCommandBufferAllocateInfo){TYPE(COMMAND_BUFFER_ALLOCATE_INFO),
                                               .commandPool = cp, .commandBufferCount = 1},
                &cb));
            VkCommandBufferBeginInfo begin = {TYPE(COMMAND_BUFFER_BEGIN_INFO)};
            CHECK(vkBeginCommandBuffer(cb, &begin));
            VkImageMemoryBarrier b = {TYPE(IMAGE_MEMORY_BARRIER), .dstAccessMask = 0x180,
                                      .newLayout = 1, .image = im2,
                                      .subresourceRange = {1, 0, 1, 0, 1}};
            vkCmdPipelineBarrier(cb, 1, 0x400, 0, 0, 0, 0, 0, 1, &b);
            if (samples > 1) {
                b.image = target;
                vkCmdPipelineBarrier(cb, 1, 0x400, 0, 0, 0, 0, 0, 1, &b);
            }
            VkImageMemoryBarrier db = b;
            db.image = depth;
            db.dstAccessMask = 0x600;
            db.subresourceRange.aspectMask = 2;
            vkCmdPipelineBarrier(cb, 0x300, 0x300, 0, 0, 0, 0, 0, 1, &db);
            b.image = im2;
            vkCmdResetQueryPool(cb, queries, 0, 2);
            VkRenderingAttachmentInfo color = {TYPE(RENDERING_ATTACHMENT_INFO), .imageView = iv,
                                               .imageLayout = 1, .loadOp = 1};
            if (samples > 1) {
                color.imageView = target_view;
                color.resolveMode = VK_RESOLVE_MODE_AVERAGE_BIT;
                color.resolveImageView = iv;
                color.resolveImageLayout = 1;
            }
            vkCmdBeginRendering(cb, &(VkRenderingInfo){
                                        TYPE(RENDERING_INFO), .renderArea = {{0, 0}, {W, W}},
                                        .layerCount = 1, .colorAttachmentCount = 1,
                                        .pColorAttachments = &color,
                                        .pDepthAttachment = &(VkRenderingAttachmentInfo){
                                            TYPE(RENDERING_ATTACHMENT_INFO),
                                            .imageView = depth_view, .imageLayout = 1, .loadOp = 1,
                                            .clearValue.depthStencil.depth = 1}});
            vkCmdBindPipeline(cb, 0, pp);
            ((PFN_vkCmdBindIndexBuffer2KHR)vkGetDeviceProcAddr(d, "vkCmdBindIndexBuffer2KHR"))(
                cb, ib, off, range, u32);
            vkCmdBindVertexBuffers(cb, 0, 1, &vb, &(VkDeviceSize){0});
            vkCmdBeginQuery(cb, queries, 0, VK_QUERY_CONTROL_PRECISE_BIT);
            vkCmdDrawIndexedIndirect(cb, ab, 0, nd, 20);
            vkCmdEndQuery(cb, queries, 0);
            vkCmdBeginQuery(cb, queries, 1, VK_QUERY_CONTROL_PRECISE_BIT);
            vkCmdDraw(cb, 6, 1, seed, 0);
            vkCmdDrawIndexedIndirect(cb, ab, 0, 1, 20);
            vkCmdDraw(cb, 3, 1, seed + 20, 0);
            vkCmdEndQuery(cb, queries, 1);
            vkCmdEndRendering(cb);
            b.srcAccessMask = 0x100;
            b.dstAccessMask = 0x800;
            b.oldLayout = 1;
            vkCmdPipelineBarrier(cb, 0x400, 0x1000, 0, 0, 0, 0, 0, 1, &b);
            vkCmdCopyImageToBuffer(
                cb, im2, 1, ob, 1,
                &(VkBufferImageCopy){.imageSubresource = {1, 0, 0, 1}, .imageExtent = {W, W, 1}});
            VkMemoryBarrier hb = {TYPE(MEMORY_BARRIER), .srcAccessMask = 0x1000,
                                  .dstAccessMask = 0x2000};
            vkCmdPipelineBarrier(cb, 0x1000, 0x4000, 0, 1, &hb, 0, 0, 0, 0);
            /* The driver prints its counters when a command buffer ends 5 s after the last time. */
            if (stop && submit == submits - 1) usleep(5200000);
            CHECK(vkEndCommandBuffer(cb));
        submit_again:
            CHECK(vkQueueSubmit(
                q, 1,
                &(VkSubmitInfo){TYPE(SUBMIT_INFO), .commandBufferCount = 1, .pCommandBuffers = &cb},
                0));
            CHECK(vkQueueWaitIdle(q));
            uint64_t h = 1469598103934665603ull;
            unsigned lit = 0;
            for (int i = 0; i < W * W * 4; i++) {
                h = (h ^ ((uint8_t *)om)[i]) * 1099511628211ull;
                lit += ((uint8_t *)om)[i] != 0;
            }
            uint64_t passed[2];
            CHECK(vkGetQueryPoolResults(d, queries, 0, 2, sizeof(passed), passed, 8,
                                        VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
            printf("case %d.%d %s %s nd%u off%u range%u hash %016llx lit %u passed %llu %llu\n",
                   seed, submit, u32 ? "u32" : "u16", lines ? "lines" : "tris", nd, off, range,
                   (unsigned long long)h, lit, (unsigned long long)passed[0],
                   (unsigned long long)passed[1]);
        }
        vkDestroyDevice(d, 0);
    }
    printf("past_range=%d straddling=%d\n", over, strad);
    return 0;
}
