/* Buffer descriptors reach the shader, also through a mutable binding, whose own
 * type does not say what was written.
 * kk_descriptor_writes COMP.spv writes the sets with vkUpdateDescriptorSets and
 * then with an update template, and checks each word the shader read. */
#include <stddef.h>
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
#define SLOT 256
#define WORDS 12
enum { STORAGE = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, UNIFORM = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
       TEXEL = VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, MUTABLE = VK_DESCRIPTOR_TYPE_MUTABLE_EXT,
       BLOCK = VK_DESCRIPTOR_TYPE_INLINE_UNIFORM_BLOCK };

static VkDevice device;
static VkBuffer buffer;
static VkBufferView views[16];
static uint32_t *words;

static VkDescriptorBufferInfo range(int slot) {
    return (VkDescriptorBufferInfo){buffer, slot * SLOT, 64};
}

static void write_one(VkDescriptorSet set, uint32_t binding, uint32_t element,
                      VkDescriptorType type, int slot) {
    VkDescriptorBufferInfo info = range(slot);
    VkWriteDescriptorSet write = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, binding, element,
                                  1, type, 0, &info, &views[slot]};
    vkUpdateDescriptorSets(device, 1, &write, 0, 0);
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                          .pApplicationInfo = &app};
    VkInstance instance;
    CHECK(vkCreateInstance(&instance_info, 0, &instance));
    VkPhysicalDevice physical;
    uint32_t n = 1;
    vkEnumeratePhysicalDevices(instance, &n, &physical);
    float priority = 1;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1,
                                          &priority};
    VkPhysicalDeviceMutableDescriptorTypeFeaturesEXT mutable_features = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MUTABLE_DESCRIPTOR_TYPE_FEATURES_EXT, 0, VK_TRUE};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
                                            &mutable_features, .inlineUniformBlock = VK_TRUE};
    const char *extensions[] = {"VK_EXT_mutable_descriptor_type", "VK_KHR_push_descriptor"};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f13,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                                      .enabledExtensionCount = 2,
                                      .ppEnabledExtensionNames = extensions};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);

    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 16 * SLOT,
                                      .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                                               VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT |
                                               VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT};
    CHECK(vkCreateBuffer(device, &buffer_info, 0, &buffer));
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(device, buffer, &need);
    VkPhysicalDeviceMemoryProperties types;
    vkGetPhysicalDeviceMemoryProperties(physical, &types);
    uint32_t type = 0;
    while (!(need.memoryTypeBits >> type & 1) || (types.memoryTypes[type].propertyFlags & 6) != 6)
        if (++type == types.memoryTypeCount) return 2;
    VkMemoryAllocateInfo memory_info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, type};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &memory_info, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&words));
    for (int slot = 0; slot < 16; slot++) {
        for (int i = 0; i < SLOT / 4; i++) words[slot * SLOT / 4 + i] = slot * 1000 + i;
        VkBufferViewCreateInfo view = {VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, 0, 0, buffer,
                                       VK_FORMAT_R32_UINT, slot * SLOT, 64};
        CHECK(vkCreateBufferView(device, &view, 0, &views[slot]));
    }

    VkDescriptorType kinds[] = {STORAGE, UNIFORM, TEXEL};
    VkMutableDescriptorTypeListEXT lists[] = {{3, kinds}};
    VkMutableDescriptorTypeCreateInfoEXT mutable_info = {
        VK_STRUCTURE_TYPE_MUTABLE_DESCRIPTOR_TYPE_CREATE_INFO_EXT, 0, 1, lists};
    VkDescriptorSetLayoutBinding bindings[] = {{0, MUTABLE, 6, VK_SHADER_STAGE_COMPUTE_BIT},
                                               {1, BLOCK, 16, VK_SHADER_STAGE_COMPUTE_BIT},
                                               {2, UNIFORM, 1, VK_SHADER_STAGE_COMPUTE_BIT},
                                               {3, TEXEL, 1, VK_SHADER_STAGE_COMPUTE_BIT},
                                               {4, STORAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutBinding pushed[] = {{0, STORAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT},
                                             {1, TEXEL, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutCreateInfo layout_infos[] = {
        {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, &mutable_info, 0, 5, bindings},
        {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0,
         VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR, 2, pushed}};
    VkDescriptorSetLayout layouts[2];
    for (int i = 0; i < 2; i++)
        CHECK(vkCreateDescriptorSetLayout(device, &layout_infos[i], 0, &layouts[i]));
    VkPipelineLayoutCreateInfo pipeline_layout_info = {
        VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 2, .pSetLayouts = layouts};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &pipeline_layout_info, 0, &layout));

    static uint32_t code[8192];
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 2;
    VkShaderModuleCreateInfo module_info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                                            .codeSize = fread(code, 1, sizeof(code), f),
                                            .pCode = code};
    fclose(f);
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, 0, &module));
    VkComputePipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                  .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"},
        .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, 0, 1, &pipeline_info, 0, &pipeline));

    VkDescriptorPoolSize sizes[] = {{MUTABLE, 12}, {BLOCK, 32}, {UNIFORM, 2}, {TEXEL, 2},
                                    {STORAGE, 2}};
    VkDescriptorPoolInlineUniformBlockCreateInfo blocks = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_INLINE_UNIFORM_BLOCK_CREATE_INFO, 0, 2};
    VkDescriptorPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, &blocks,
                                            0, 2, 5, sizes};
    VkDescriptorPool pool;
    CHECK(vkCreateDescriptorPool(device, &pool_info, 0, &pool));
    VkCommandPoolCreateInfo command_pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    VkCommandPool command_pool;
    CHECK(vkCreateCommandPool(device, &command_pool_info, 0, &command_pool));
    PFN_vkCmdPushDescriptorSetKHR push =
        (PFN_vkCmdPushDescriptorSetKHR)vkGetDeviceProcAddr(device, "vkCmdPushDescriptorSetKHR");

    int wrong = 0;
    for (int with_template = 0; with_template < 2; with_template++) {
        VkDescriptorSetAllocateInfo set_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                                pool, 1, layouts};
        VkDescriptorSet set;
        CHECK(vkAllocateDescriptorSets(device, &set_info, &set));
        uint32_t block[4] = {70, 71, 72, 73};
        /* Elements 3 and 4 change their type. */
        write_one(set, 0, 3, TEXEL, 9);
        write_one(set, 0, 4, STORAGE, 9);
        if (with_template) {
            struct {
                VkDescriptorBufferInfo buffers[5];
                VkBufferView texels[3];
                uint32_t block[4];
            } data = {{range(1), range(2), range(4), range(6), range(15)},
                      {views[3], views[5], views[7]},
                      {70, 71, 72, 73}};
#define BUFFER(i) offsetof(__typeof__(data), buffers[i]), 0
#define VIEW(i) offsetof(__typeof__(data), texels[i]), 0
            VkDescriptorUpdateTemplateEntry entries[] = {
                {0, 0, 1, STORAGE, BUFFER(0)}, {0, 1, 1, UNIFORM, BUFFER(1)},
                {0, 3, 1, STORAGE, BUFFER(2)}, {2, 0, 1, UNIFORM, BUFFER(3)},
                {4, 0, 1, STORAGE, BUFFER(4)}, {0, 2, 1, TEXEL, VIEW(0)},
                {0, 4, 1, TEXEL, VIEW(1)},     {3, 0, 1, TEXEL, VIEW(2)},
                {1, 0, 16, BLOCK, offsetof(__typeof__(data), block), 0}};
            VkDescriptorUpdateTemplateCreateInfo template_info = {
                VK_STRUCTURE_TYPE_DESCRIPTOR_UPDATE_TEMPLATE_CREATE_INFO,
                .descriptorUpdateEntryCount = sizeof(entries) / sizeof(*entries),
                .pDescriptorUpdateEntries = entries,
                .templateType = VK_DESCRIPTOR_UPDATE_TEMPLATE_TYPE_DESCRIPTOR_SET,
                .descriptorSetLayout = layouts[0]};
            VkDescriptorUpdateTemplate update;
            CHECK(vkCreateDescriptorUpdateTemplate(device, &template_info, 0, &update));
            vkUpdateDescriptorSetWithTemplate(device, set, update, &data);
        } else {
            write_one(set, 0, 0, STORAGE, 1);
            write_one(set, 0, 1, UNIFORM, 2);
            write_one(set, 0, 2, TEXEL, 3);
            write_one(set, 0, 3, STORAGE, 4);
            write_one(set, 0, 4, TEXEL, 5);
            write_one(set, 2, 0, UNIFORM, 6);
            write_one(set, 3, 0, TEXEL, 7);
            write_one(set, 4, 0, STORAGE, 15);
            VkWriteDescriptorSetInlineUniformBlock data = {
                VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_INLINE_UNIFORM_BLOCK, 0, 16, block};
            VkWriteDescriptorSet write = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, &data, set, 1, 0,
                                          16, BLOCK};
            vkUpdateDescriptorSets(device, 1, &write, 0, 0);
        }
        VkCopyDescriptorSet copy = {VK_STRUCTURE_TYPE_COPY_DESCRIPTOR_SET, 0, set, 0, 0, set, 0, 5,
                                    1};
        vkUpdateDescriptorSets(device, 0, 0, 1, &copy);

        VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                                                    0, command_pool, 0, 1};
        VkCommandBuffer commands;
        CHECK(vkAllocateCommandBuffers(device, &command_info, &commands));
        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(commands, &begin));
        vkCmdBindPipeline(commands, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(commands, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
        VkDescriptorBufferInfo pushed_buffer = range(8);
        VkWriteDescriptorSet push_writes[] = {
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, 0, 0, 0, 1, STORAGE, 0, &pushed_buffer},
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, 0, 1, 0, 1, TEXEL, .pTexelBufferView =
                                                                               &views[10]}};
        push(commands, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 1, 2, push_writes);
        vkCmdDispatch(commands, 1, 1, 1);
        VkMemoryBarrier barrier = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_SHADER_WRITE_BIT,
                                   VK_ACCESS_HOST_READ_BIT};
        vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                             VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, 0, 0, 0);
        CHECK(vkEndCommandBuffer(commands));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &commands};
        uint32_t *out = words + 15 * SLOT / 4;
        for (int i = 0; i < WORDS; i++) out[i] = 0xdeadu;
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));
        static const uint32_t want[WORDS] = {1001, 2000, 3001, 4001, 5001,  1001,
                                             71,   6000, 7001, 8001, 10001, 16};
        for (int i = 0; i < WORDS; i++) {
            if (out[i] == want[i]) continue;
            printf("%s word %d: got %u want %u\n", with_template ? "template" : "update", i, out[i],
                   want[i]);
            wrong++;
        }
    }
    printf("words=%d wrong=%d\n", 2 * WORDS, wrong);
    vkDestroyDevice(device, 0);
    return 0;
}
