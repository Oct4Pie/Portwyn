/* Draws one triangle through a geometry shader and checks the colour that its outputs carry. */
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
    if (argc != 4)
        return 2;

    VkApplicationInfo ai = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &ai};
    VkInstance in;
    C(vkCreateInstance(&ii, 0, &in));
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(in, &n, &pd);
    VkPhysicalDeviceVulkan13Features v13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .pNext = NULL};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &v13};
    vkGetPhysicalDeviceFeatures2(pd, &f2);
    float pr = 1;
    VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1,
                                  .pQueuePriorities = &pr};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &f2, .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &qi};
    C(vkCreateDevice(pd, &di, 0, &d));
    VkQueue q;
    vkGetDeviceQueue(d, 0, 0, &q);
    VkShaderModule vs = mod(argv[1]);
    VkShaderModule gs = mod(argv[2]);
    VkShaderModule fs = mod(argv[3]);
    VkImageCreateInfo ic = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                            .imageType = VK_IMAGE_TYPE_2D,
                            .format = VK_FORMAT_R8G8B8A8_UNORM,
                            .extent = {16, 16, 1},
                            .mipLevels = 1,
                            .arrayLayers = 1,
                            .samples = 1,
                            .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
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
                                .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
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
    unsigned char *px;
    vkMapMemory(d, m2, 0, VK_WHOLE_SIZE, 0, (void **)&px);
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    VkPipelineLayout pl;
    C(vkCreatePipelineLayout(d, &li, 0, &pl));
    VkCommandPoolCreateInfo ci = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool cp;
    C(vkCreateCommandPool(d, &ci, 0, &cp));
    {
        VkPipelineShaderStageCreateInfo ss[3] = {
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
             .module = vs, .pName = "main"},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
             .module = fs, .pName = "main"},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_GEOMETRY_BIT,
             .module = gs, .pName = "main"}};
        VkPipelineVertexInputStateCreateInfo vin = {
            VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        VkPipelineInputAssemblyStateCreateInfo ia = {
            VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
        VkViewport vp = {0, 0, 16, 16, 0, 1};
        VkRect2D sc = {{0, 0}, {16, 16}};
        VkPipelineViewportStateCreateInfo vs_ = {VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
                                                 .viewportCount = 1, .pViewports = &vp, .scissorCount = 1,
                                                 .pScissors = &sc};
        VkPipelineRasterizationStateCreateInfo rs = {
            VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
        VkPipelineMultisampleStateCreateInfo ms = {VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
                                                   .rasterizationSamples = 1};
        VkPipelineColorBlendAttachmentState ba = {.colorWriteMask = 15};
        VkPipelineColorBlendStateCreateInfo cb = {VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
                                                  .attachmentCount = 1, .pAttachments = &ba};
        VkPipelineRenderingCreateInfo ri = {VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                                            .colorAttachmentCount = 1, .pColorAttachmentFormats = &ic.format};
        VkGraphicsPipelineCreateInfo gi = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                           .pNext = &ri,
                                           .stageCount = 3,
                                           .pStages = ss,
                                           .pVertexInputState = &vin,
                                           .pInputAssemblyState = &ia,
                                           .pViewportState = &vs_,
                                           .pRasterizationState = &rs,
                                           .pMultisampleState = &ms,
                                           .pColorBlendState = &cb,
                                           .layout = pl};
        VkPipeline p;
        C(vkCreateGraphicsPipelines(d, 0, 1, &gi, 0, &p));
        VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = cp,
                                          .commandBufferCount = 1};
        VkCommandBuffer c;
        C(vkAllocateCommandBuffers(d, &ca, &c));
        VkCommandBufferBeginInfo be = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        vkBeginCommandBuffer(c, &be);
        VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                                  .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                                  .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, .image = im,
                                  .subresourceRange = vi.subresourceRange};
        vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0,
                             0, 0, 0, 1, &b);
        VkRenderingAttachmentInfo at = {
            VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = iv,
            .imageLayout = VK_IMAGE_LAYOUT_GENERAL,      .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
            .storeOp = VK_ATTACHMENT_STORE_OP_STORE,     .clearValue.color = {{0, 0, 0, 0}}};
        VkRenderingInfo re = {VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = sc, .layerCount = 1,
                              .colorAttachmentCount = 1, .pColorAttachments = &at};
        vkCmdBeginRendering(c, &re);
        vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS, p);
        vkCmdDraw(c, 3, 1, 0, 0);
        vkCmdEndRendering(c);
        b.oldLayout = VK_IMAGE_LAYOUT_GENERAL;
        b.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        b.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0,
                             0, 0, 0, 1, &b);
        VkBufferImageCopy cc = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                                .imageExtent = {16, 16, 1}};
        vkCmdCopyImageToBuffer(c, im, VK_IMAGE_LAYOUT_GENERAL, bu, 1, &cc);
        C(vkEndCommandBuffer(c));
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &c};
        C(vkQueueSubmit(q, 1, &si, 0));
        C(vkQueueWaitIdle(q));
        const unsigned char want[4] = {64, 128, 191, 255}, *got = px + 4 * (8 * 16 + 8);
        int ok = 1;
        for (int i = 0; i < 4; i++)
            ok &= abs(got[i] - want[i]) <= 1;
        printf("%s %u %u %u %u\n", ok ? "PASS" : "FAIL", got[0], got[1], got[2], got[3]);
        return !ok;
    }
}
