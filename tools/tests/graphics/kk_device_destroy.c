/* Destroys devices whose compile workers still have pipelines to finish.
 * kk_device_destroy ROUNDS VERT.spv FRAG.spv; run it with guarded malloc. */
#include <stdio.h>
#include <stdlib.h>
#include <vulkan/vulkan.h>

#define CHECK(x)                                                                                   \
    do {                                                                                           \
        VkResult r_ = (x);                                                                         \
        if (r_) {                                                                                  \
            printf("%s = %d\n", #x, r_);                                                           \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)
#define PIPELINES 6

/* Read by kk_destroyed_locks.c. */
int destroying_device;

static VkShaderModule load(VkDevice device, const char *path) {
    static uint32_t code[8192];
    FILE *f = fopen(path, "rb");
    if (!f) exit(2);
    size_t size = fread(code, 1, sizeof(code), f);
    fclose(f);
    VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &info, 0, &module));
    return module;
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    VkPhysicalDevice physical;
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo queue = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                     &priority};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            .dynamicRendering = VK_TRUE};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue};
    for (int round = 0; round < atoi(argv[1]); round++) {
        VkDevice device;
        CHECK(vkCreateDevice(physical, &device_info, 0, &device));
        VkShaderModule modules[2] = {load(device, argv[2]), load(device, argv[3])};
        VkPushConstantRange push = {VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(float)};
        VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                                  .pushConstantRangeCount = 1,
                                                  .pPushConstantRanges = &push};
        VkPipelineLayout layout;
        CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
        VkPipeline pipelines[PIPELINES];
        for (int i = 0; i < PIPELINES; i++) {
            VkPipelineShaderStageCreateInfo stages[2] = {
                {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                 VK_SHADER_STAGE_VERTEX_BIT, modules[0], "main"},
                {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                 VK_SHADER_STAGE_FRAGMENT_BIT, modules[1], "main"}};
            VkPipelineVertexInputStateCreateInfo input = {
                VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
            VkPipelineInputAssemblyStateCreateInfo assembly = {
                VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
                .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
            VkViewport viewport = {0, 0, 64, 64, 0, 1};
            VkRect2D scissor = {{0, 0}, {64, 64}};
            VkPipelineViewportStateCreateInfo viewports = {
                VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &viewport, 1,
                &scissor};
            VkPipelineRasterizationStateCreateInfo raster = {
                VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1};
            VkPipelineMultisampleStateCreateInfo samples = {
                VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
                .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
            VkPipelineColorBlendAttachmentState blends[2] = {{.colorWriteMask = 1 + i},
                                                             {.colorWriteMask = 15}};
            VkPipelineColorBlendStateCreateInfo blend = {
                VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 2,
                .pAttachments = blends};
            VkFormat formats[2] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM};
            VkPipelineRenderingCreateInfo rendering = {
                VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, 0, 0, 2, formats};
            VkGraphicsPipelineCreateInfo info = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                                                 .pNext = &rendering,
                                                 .stageCount = 2,
                                                 .pStages = stages,
                                                 .pVertexInputState = &input,
                                                 .pInputAssemblyState = &assembly,
                                                 .pViewportState = &viewports,
                                                 .pRasterizationState = &raster,
                                                 .pMultisampleState = &samples,
                                                 .pColorBlendState = &blend,
                                                 .layout = layout};
            CHECK(vkCreateGraphicsPipelines(device, 0, 1, &info, 0, &pipelines[i]));
        }
        for (int i = 0; i < PIPELINES; i++)
            vkDestroyPipeline(device, pipelines[i], 0);
        vkDestroyPipelineLayout(device, layout, 0);
        for (int i = 0; i < 2; i++)
            vkDestroyShaderModule(device, modules[i], 0);
        destroying_device = 1;
        vkDestroyDevice(device, 0);
        destroying_device = 0;
    }
    vkDestroyInstance(instance, 0);
    printf("rounds=%s\n", argv[1]);
    return 0;
}
