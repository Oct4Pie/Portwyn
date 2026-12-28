/* Depth comparisons outside the texture, with fixed and custom border colors.
 * kk_shadow_border COMP.spv; exits with 1 if a comparison is wrong. */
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

static VkDevice device;
static VkPhysicalDevice physical;
static VkQueue queue;
static VkCommandPool pool;
static VkCommandBuffer command;

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if (bits >> i & 1 && (p.memoryTypes[i].propertyFlags & flags) == flags) return i;
    exit(255);
}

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

static VkBuffer mapped_buffer(VkDeviceSize size, VkBufferUsageFlags usage, uint32_t **data) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(device, &info, 0, &buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, buffer, &r);
    VkMemoryAllocateInfo allocate = {
        VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
        memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindBufferMemory(device, buffer, memory, 0));
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)data));
    return buffer;
}

static void barrier(void) {
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
}

static void begin(void) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkResetCommandPool(device, pool, 0));
    CHECK(vkBeginCommandBuffer(command, &info));
}

static void submit(void) {
    barrier();
    CHECK(vkEndCommandBuffer(command));
    VkSubmitInfo info = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                         .pCommandBuffers = &command};
    CHECK(vkQueueSubmit(queue, 1, &info, 0));
    CHECK(vkQueueWaitIdle(queue));
}

static void to_general(VkImage image, VkImageAspectFlags aspects) {
    VkImageMemoryBarrier general = {
        VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
        VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, image,
        {aspects, 0, VK_REMAINING_MIP_LEVELS, 0, VK_REMAINING_ARRAY_LAYERS}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &general);
}

static VkImage image(VkFormat format, uint32_t size, VkImageUsageFlags usage) {
    VkImageCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0, 0, VK_IMAGE_TYPE_2D, format,
                              {size, size, 1}, 1, 1, VK_SAMPLE_COUNT_1_BIT,
                              VK_IMAGE_TILING_OPTIMAL, usage};
    VkImage image;
    CHECK(vkCreateImage(device, &info, 0, &image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    VkDeviceMemory memory;
    CHECK(vkAllocateMemory(device, &allocate, 0, &memory));
    CHECK(vkBindImageMemory(device, image, memory, 0));
    return image;
}

static VkImageView view(VkImage image, VkFormat format, VkImageAspectFlags aspect) {
    VkImageViewCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
                                  .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
                                  .subresourceRange = {aspect, 0, 1, 0, 1}};
    VkImageView view;
    CHECK(vkCreateImageView(device, &info, 0, &view));
    return view;
}

static void create_device(void) {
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
    VkPhysicalDeviceCustomBorderColorFeaturesEXT extra = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_CUSTOM_BORDER_COLOR_FEATURES_EXT,
        .customBorderColors = VK_TRUE, .customBorderColorWithoutFormat = VK_TRUE};
    const char *extension = VK_EXT_CUSTOM_BORDER_COLOR_EXTENSION_NAME;
    VkPhysicalDeviceFeatures features = {0};
    VkDeviceCreateInfo info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &extra,
                               .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                               .enabledExtensionCount = 1, .ppEnabledExtensionNames = &extension,
                               .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

struct border {
    const char *name;
    VkBorderColor color;
    float custom[4];
    float depth;
};
/* Metal compares with 0 or 1 only. 0.25 and 0.75 are on the right side of 0.5. */
static const struct border borders[] = {
    {"transparent black", VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK, {0}, 0},
    {"opaque black", VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK, {0}, 0},
    {"opaque white", VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE, {0}, 1},
    {"custom 0", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {0, 0, 0, 0}, 0},
    {"custom 0, alpha 1", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {0, 0, 0, 1}, 0},
    {"custom red 0", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {0, 1, 1, 1}, 0},
    {"custom 0.25", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {.25f, .25f, .25f, 1}, .25f},
    {"custom 0.75", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {.75f, .75f, .75f, 0}, .75f},
    {"custom red 1", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {1, 0, 0, 0}, 1},
    {"custom 1", VK_BORDER_COLOR_FLOAT_CUSTOM_EXT, {1, 1, 1, 1}, 1}};

int main(int argc, char **argv) {
    if (argc != 2) return 255;
    create_device();
    VkDescriptorSetLayoutBinding bindings[2] = {
        {0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutCreateInfo set_info = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0, 2, bindings};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, 0, &set_layout));
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .setLayoutCount = 1, .pSetLayouts = &set_layout};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkComputePipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = layout,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                  VK_SHADER_STAGE_COMPUTE_BIT, load(argv[1]), "main"}};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, 0, 1, &pipeline_info, 0, &pipeline));
    VkDescriptorPoolSize sizes[2] = {{VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1},
                                     {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1}};
    VkDescriptorPoolCreateInfo descriptor_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0,
                                                  0, 1, 2, sizes};
    VkDescriptorPool descriptors;
    CHECK(vkCreateDescriptorPool(device, &descriptor_info, 0, &descriptors));
    VkDescriptorSetAllocateInfo allocate = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                            descriptors, 1, &set_layout};
    VkDescriptorSet set;
    CHECK(vkAllocateDescriptorSets(device, &allocate, &set));
    uint32_t *data;
    VkDescriptorBufferInfo result = {
        mapped_buffer(64, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &data), 0, VK_WHOLE_SIZE};

    static const VkFormat formats[] = {VK_FORMAT_D16_UNORM, VK_FORMAT_D32_SFLOAT};
    static const VkCompareOp compares[] = {VK_COMPARE_OP_LESS_OR_EQUAL, VK_COMPARE_OP_GREATER};
    int count = 0, wrong = 0;
    for (size_t c = 0; c < COUNT(formats) * COUNT(compares) * COUNT(borders); c++) {
        const VkFormat format = formats[c / COUNT(borders) / COUNT(compares)];
        const VkCompareOp compare = compares[c / COUNT(borders) % COUNT(compares)];
        const struct border *border = &borders[c % COUNT(borders)];
        VkImage depth = image(format, 4, VK_IMAGE_USAGE_SAMPLED_BIT |
                                             VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT |
                                             VK_IMAGE_USAGE_TRANSFER_DST_BIT);
        VkSamplerCustomBorderColorCreateInfoEXT custom = {
            VK_STRUCTURE_TYPE_SAMPLER_CUSTOM_BORDER_COLOR_CREATE_INFO_EXT, .format = format};
        memcpy(custom.customBorderColor.float32, border->custom, sizeof(border->custom));
        const bool is_custom = border->color == VK_BORDER_COLOR_FLOAT_CUSTOM_EXT;
        VkSamplerCreateInfo sampler_info = {
            VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, is_custom ? &custom : 0,
            .addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER,
            .addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER,
            .addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER, .compareEnable = VK_TRUE,
            .compareOp = compare, .borderColor = border->color};
        VkDescriptorImageInfo texture = {0, view(depth, format, VK_IMAGE_ASPECT_DEPTH_BIT),
                                         VK_IMAGE_LAYOUT_GENERAL};
        CHECK(vkCreateSampler(device, &sampler_info, 0, &texture.sampler));
        VkWriteDescriptorSet writes[2] = {
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 0, 0, 1,
             VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &texture},
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 1, 0, 1,
             VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 0, &result}};
        vkUpdateDescriptorSets(device, 2, writes, 0, 0);
        begin();
        to_general(depth, VK_IMAGE_ASPECT_DEPTH_BIT);
        VkClearDepthStencilValue inside = {border->depth < .5f, 0};
        VkImageSubresourceRange all = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, 1, 0, 1};
        vkCmdClearDepthStencilImage(command, depth, VK_IMAGE_LAYOUT_GENERAL, &inside, 1, &all);
        barrier();
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
        vkCmdDispatch(command, 1, 1, 1);
        submit();
        /* The shader compares 0.5 inside and outside. */
        const float *got = (const float *)data;
        for (int outside = 0; outside < 2; outside++) {
            const float stored = outside ? border->depth : inside.depth;
            const float want = compare == VK_COMPARE_OP_GREATER ? .5f > stored : .5f <= stored;
            count++;
            if (got[outside] == want) continue;
            wrong++;
            printf("format %d, compare %d, %s, %s: %g, not %g\n", format, compare, border->name,
                   outside ? "outside" : "inside", got[outside], want);
        }
    }
    printf("comparisons=%d wrong=%d\n", count, wrong);
    return wrong != 0;
}
