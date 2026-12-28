/* Draws at depth 0.5 with each clamp and clip setting, and reads the depth back.
 * The second viewport has another range, for geometry shaders that select it. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
#define C(x)                                                                                                 \
    do {                                                                                                     \
        VkResult r_ = (x);                                                                                   \
        if (r_) {                                                                                            \
            printf("%s = %d\n", #x, r_);                                                                     \
            exit(2);                                                                                         \
        }                                                                                                    \
    } while (0)
static VkDevice d;
static VkPhysicalDevice pd;
static VkShaderModule mod(const char *p) {
    FILE *f = fopen(p, "rb");
    static uint32_t b[65536];
    size_t n = fread(b, 1, sizeof b, f);
    fclose(f);
    VkShaderModuleCreateInfo i = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = n, .pCode = b};
    VkShaderModule m;
    C(vkCreateShaderModule(d, &i, 0, &m));
    return m;
}
static uint32_t mt(uint32_t bits, VkMemoryPropertyFlags w) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(pd, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if ((bits >> i & 1) && (p.memoryTypes[i].propertyFlags & w) == w)
            return i;
    exit(3);
}
int main(int argc, char **argv) {
    if (argc != 5)
        return 2;

    VkApplicationInfo ai = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &ai};
    VkInstance in;
    C(vkCreateInstance(&ii, 0, &in));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(in, &n, &pd);
    VkPhysicalDeviceDepthClipEnableFeaturesEXT dc = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_ENABLE_FEATURES_EXT};
    VkPhysicalDeviceVulkan13Features v13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .pNext = &dc};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &v13};
    vkGetPhysicalDeviceFeatures2(pd, &f2);
    printf("depthClipEnable=%u geometryShader=%u dynamicRendering=%u\n", dc.depthClipEnable,
           f2.features.geometryShader, v13.dynamicRendering);
    float pr = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1,
                                  .pQueuePriorities = &pr};
    const char *ex[] = {"VK_EXT_depth_clip_enable"};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                             .pNext = &f2,
                             .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &qi,
                             .enabledExtensionCount = 1,
                             .ppEnabledExtensionNames = ex};
    C(vkCreateDevice(pd, &di, 0, &d));
    VkQueue q;
    vkGetDeviceQueue(d, 0, 0, &q);
    VkShaderModule vs = mod(argv[1]);
    VkShaderModule gs[2] = {mod(argv[2]), mod(argv[3])};
    VkShaderModule fs = mod(argv[4]);
    int failed = 0;
    VkImageCreateInfo ic = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                            .imageType = VK_IMAGE_TYPE_2D,
                            .format = VK_FORMAT_D32_SFLOAT,
                            .extent = {16, 16, 1},
                            .mipLevels = 1,
                            .arrayLayers = 1,
                            .samples = 1,
                            .usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT |
                                     VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    VkImage im;
    C(vkCreateImage(d, &ic, 0, &im));
    VkMemoryRequirements mr;
    vkGetImageMemoryRequirements(d, im, &mr);
    VkMemoryAllocateInfo ma = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size,
                               .memoryTypeIndex = mt(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
    VkDeviceMemory m1, m2;
    C(vkAllocateMemory(d, &ma, 0, &m1));
    vkBindImageMemory(d, im, m1, 0);
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = im,
                                .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = ic.format,
                                .subresourceRange = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, 1, 0, 1}};
    VkImageView iv;
    C(vkCreateImageView(d, &vi, 0, &iv));
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 1024,
                             .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    VkBuffer bu;
    C(vkCreateBuffer(d, &bi, 0, &bu));
    vkGetBufferMemoryRequirements(d, bu, &mr);
    ma.allocationSize = mr.size;
    ma.memoryTypeIndex =
        mt(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    C(vkAllocateMemory(d, &ma, 0, &m2));
    vkBindBufferMemory(d, bu, m2, 0);
    float *px;
    vkMapMemory(d, m2, 0, VK_WHOLE_SIZE, 0, (void **)&px);
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    VkPipelineLayout pl;
    C(vkCreatePipelineLayout(d, &li, 0, &pl));
    VkCommandPoolCreateInfo ci = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool cp;
    C(vkCreateCommandPool(d, &ci, 0, &cp));
    for (int geom = 0; geom < 3; geom++)
        for (int clamp = 0; clamp < 2; clamp++)
            for (int clip = 0; clip < 2; clip++) {
                VkPipelineShaderStageCreateInfo ss[3] = {
                    {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
                     .module = vs, .pName = "main"},
                    {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                     .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = fs, .pName = "main"},
                    {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                     .stage = VK_SHADER_STAGE_GEOMETRY_BIT, .module = gs[geom == 2], .pName = "main"}};
                VkPipelineVertexInputStateCreateInfo vin = {
                    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
                VkPipelineInputAssemblyStateCreateInfo ia = {
                    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
                    .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
                VkViewport vp[2] = {{0, 0, 16, 16, 0.25f, 0.5f}, {0, 0, 16, 16, 0.5f, 1.0f}};
                VkRect2D sc[2] = {{{0, 0}, {16, 16}}, {{0, 0}, {16, 16}}};
                VkPipelineViewportStateCreateInfo vs_ = {
                    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 2,
                    .pViewports = vp, .scissorCount = 2, .pScissors = sc};
                VkPipelineRasterizationDepthClipStateCreateInfoEXT cl = {
                    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_DEPTH_CLIP_STATE_CREATE_INFO_EXT,
                    .depthClipEnable = clip};
                VkPipelineRasterizationStateCreateInfo rs = {
                    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .pNext = &cl,
                    .depthClampEnable = clamp, .lineWidth = 1};
                VkPipelineMultisampleStateCreateInfo ms = {
                    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, .rasterizationSamples = 1};
                VkPipelineDepthStencilStateCreateInfo ds = {
                    VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, .depthTestEnable = 1,
                    .depthWriteEnable = 1, .depthCompareOp = VK_COMPARE_OP_ALWAYS};
                VkPipelineRenderingCreateInfo ri = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                                    .depthAttachmentFormat = ic.format};
                VkGraphicsPipelineCreateInfo gi = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                                   .pNext = &ri,
                                                   .stageCount = geom ? 3 : 2,
                                                   .pStages = ss,
                                                   .pVertexInputState = &vin,
                                                   .pInputAssemblyState = &ia,
                                                   .pViewportState = &vs_,
                                                   .pRasterizationState = &rs,
                                                   .pMultisampleState = &ms,
                                                   .pDepthStencilState = &ds,
                                                   .layout = pl};
                VkPipeline p;
                C(vkCreateGraphicsPipelines(d, 0, 1, &gi, 0, &p));
                VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                                                  .commandPool = cp, .commandBufferCount = 1};
                VkCommandBuffer c;
                C(vkAllocateCommandBuffers(d, &ca, &c));
                VkCommandBufferBeginInfo be = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
                vkBeginCommandBuffer(c, &be);
                VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                                          .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                                          .dstAccessMask = VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
                                          .image = im, .subresourceRange = vi.subresourceRange};
                vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                     VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &b);
                VkRenderingAttachmentInfo at = {
                    VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = iv,
                    .imageLayout = VK_IMAGE_LAYOUT_GENERAL,      .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
                    .storeOp = VK_ATTACHMENT_STORE_OP_STORE,     .clearValue.depthStencil = {1, 0}};
                VkRenderingInfo re = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = sc[0], .layerCount = 1,
                                      .pDepthAttachment = &at};
                vkCmdBeginRendering(c, &re);
                vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS, p);
                vkCmdDraw(c, 3, 1, 0, 0);
                vkCmdEndRendering(c);
                b.oldLayout = VK_IMAGE_LAYOUT_GENERAL;
                b.srcAccessMask = VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
                b.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
                vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                     VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &b);
                VkBufferImageCopy cc = {.imageSubresource = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, 0, 1},
                                        .imageExtent = {16, 16, 1}};
                vkCmdCopyImageToBuffer(c, im, VK_IMAGE_LAYOUT_GENERAL, bu, 1, &cc);
                C(vkEndCommandBuffer(c));
                VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                                   .pCommandBuffers = &c};
                C(vkQueueSubmit(q, 1, &si, 0));
                C(vkQueueWaitIdle(q));
                float want = geom == 2 ? 0.75f : 0.375f, got = px[8 * 16 + 8];
                int ok = got > want - 0.001f && got < want + 0.001f;
                failed |= !ok;
                printf("%s geometry=%d clamp=%d clip=%d depth=%.4f want=%.4f\n", ok ? "PASS" : "FAIL", geom,
                       clamp, clip, got, want);
            }
    return failed;
}
