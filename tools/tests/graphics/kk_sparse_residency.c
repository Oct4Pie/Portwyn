/* Residency and texels that a shader reads from every level of a sparse image, one
 * tile of which has no memory.
 * kk_sparse_residency SHADER FORMAT TEXEL_BYTES WIDTH HEIGHT STORAGE FETCH
 * Without arguments: tile updates of two images in turn. */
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
#define PAGE 65536u
#define MAX(a, b) ((a) > (b) ? (a) : (b))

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
    VkPhysicalDeviceFeatures features = {.sparseBinding = VK_TRUE,
                                         .sparseResidencyImage2D = VK_TRUE,
                                         .shaderResourceResidency = VK_TRUE};
    VkDeviceCreateInfo info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                               .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                               .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
}

struct image {
    VkImage image;
    VkMemoryRequirements memory;
    VkSparseImageMemoryRequirements sparse;
    VkDeviceMemory pages;
};

static struct image sparse_image(VkFormat format, uint32_t w, uint32_t h, uint32_t levels,
                                 VkImageUsageFlags usage) {
    struct image i;
    VkImageCreateInfo info = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0,
        VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT, VK_IMAGE_TYPE_2D,
        format, {w, h, 1}, levels, 1, VK_SAMPLE_COUNT_1_BIT, VK_IMAGE_TILING_OPTIMAL,
        VK_IMAGE_USAGE_TRANSFER_DST_BIT | usage};
    CHECK(vkCreateImage(device, &info, 0, &i.image));
    vkGetImageMemoryRequirements(device, i.image, &i.memory);
    uint32_t n = 1;
    vkGetImageSparseMemoryRequirements(device, i.image, &n, &i.sparse);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, i.memory.size,
                                     memory_type(i.memory.memoryTypeBits, 0)};
    CHECK(vkAllocateMemory(device, &allocate, 0, &i.pages));
    return i;
}

/* Binds every tile and the mip tail, but for the second tile of level 0 */
static void bind_all(struct image *i, uint32_t w, uint32_t h, uint32_t levels) {
    const VkExtent3D tile = i->sparse.formatProperties.imageGranularity;
    VkSparseImageMemoryBind tiles[64];
    uint32_t n = 0;
    VkDeviceSize page = 0;
    for (uint32_t l = 0; l < MIN(levels, i->sparse.imageMipTailFirstLod); l++)
        for (uint32_t y = 0; y < MAX(h >> l, 1); y += tile.height)
            for (uint32_t x = 0; x < MAX(w >> l, 1); x += tile.width, page += PAGE) {
                if (l == 0 && y == 0 && x == tile.width) continue;
                tiles[n++] = (VkSparseImageMemoryBind){
                    {VK_IMAGE_ASPECT_COLOR_BIT, l, 0}, {x, y, 0},
                    {MIN(tile.width, MAX(w >> l, 1) - x), MIN(tile.height, MAX(h >> l, 1) - y), 1},
                    i->pages, page, 0};
            }
    VkSparseMemoryBind tail = {i->sparse.imageMipTailOffset, i->sparse.imageMipTailSize, i->pages,
                               page, 0};
    VkSparseImageMemoryBindInfo tile_info = {i->image, n, tiles};
    VkSparseImageOpaqueMemoryBindInfo tail_info = {i->image, 1, &tail};
    VkBindSparseInfo bind = {VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
                             .imageOpaqueBindCount = tail.size != 0, .pImageOpaqueBinds = &tail_info,
                             .imageBindCount = n != 0, .pImageBinds = &tile_info};
    CHECK(vkQueueBindSparse(queue, 1, &bind, 0));
}

/* Updates tiles of two images in turn, of which shaders write the second */
static void alternate(void) {
    const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    struct image i[2] = {sparse_image(format, 256, 256, 1, VK_IMAGE_USAGE_SAMPLED_BIT),
                         sparse_image(format, 256, 256, 1, VK_IMAGE_USAGE_STORAGE_BIT)};
    for (int round = 0; round < 8; round++) bind_all(&i[round & 1], 256, 256, 1);
    CHECK(vkQueueWaitIdle(queue));
    printf("updated\n");
}

int main(int argc, char **argv) {
    create_device();
    if (argc == 1) {
        alternate();
        return 0;
    }
    if (argc != 8) return 255;
    const VkFormat format = atoi(argv[2]);
    const uint32_t texel = atoi(argv[3]), w = atoi(argv[4]), h = atoi(argv[5]);
    const VkImageUsageFlags usage = (atoi(argv[6]) ? VK_IMAGE_USAGE_STORAGE_BIT : 0) |
                                    (atoi(argv[7]) ? VK_IMAGE_USAGE_SAMPLED_BIT : 0);
    const VkDescriptorType type = atoi(argv[7]) ? VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE
                                                : VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
    uint32_t levels = 1;
    while (MAX(w, h) >> levels) levels++;
    struct image image = sparse_image(format, w, h, levels, usage);
    const VkExtent3D tile = image.sparse.formatProperties.imageGranularity;
    bind_all(&image, w, h, levels);

    uint32_t *source, *result;
    VkBuffer upload = mapped_buffer(w * h * texel, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, &source);
    VkBuffer output = mapped_buffer(w * h * 4, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &result);
    for (uint32_t i = 0; i < w * h; i++) {
        const uint32_t value = 1 + i % 251;
        memset((char *)source + i * texel, 0, texel);
        memcpy((char *)source + i * texel, &value, MIN(texel, 4));
    }

    static uint32_t code[4096];
    FILE *file = fopen(argv[1], "rb");
    if (!file) return 255;
    VkShaderModuleCreateInfo module_info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                                            .codeSize = fread(code, 1, sizeof(code), file),
                                            .pCode = code};
    VkShaderModule module;
    CHECK(vkCreateShaderModule(device, &module_info, 0, &module));
    VkDescriptorSetLayoutBinding bindings[] = {
        {0, type, 1, VK_SHADER_STAGE_COMPUTE_BIT},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutCreateInfo set_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                                                0, 0, 2, bindings};
    VkDescriptorSetLayout set_layout;
    CHECK(vkCreateDescriptorSetLayout(device, &set_info, 0, &set_layout));
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                                              .setLayoutCount = 1, .pSetLayouts = &set_layout};
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &layout_info, 0, &layout));
    VkComputePipelineCreateInfo pipeline_info = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0,
                  VK_SHADER_STAGE_COMPUTE_BIT, module, "main"},
        .layout = layout};
    VkPipeline pipeline;
    CHECK(vkCreateComputePipelines(device, 0, 1, &pipeline_info, 0, &pipeline));
    VkDescriptorPoolSize sizes[] = {{type, 16}, {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 16}};
    VkDescriptorPoolCreateInfo descriptor_info = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0,
                                                  0, 16, 2, sizes};
    VkDescriptorPool descriptors;
    CHECK(vkCreateDescriptorPool(device, &descriptor_info, 0, &descriptors));

    int wrong = 0;
    for (uint32_t l = 0; l < levels; l++) {
        const uint32_t lw = MAX(w >> l, 1), lh = MAX(h >> l, 1);
        VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, 0, 0,
                                           image.image, VK_IMAGE_VIEW_TYPE_2D, format, {0},
                                           {VK_IMAGE_ASPECT_COLOR_BIT, l, 1, 0, 1}};
        VkImageView view;
        CHECK(vkCreateImageView(device, &view_info, 0, &view));
        VkDescriptorSetAllocateInfo allocate = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0,
                                                descriptors, 1, &set_layout};
        VkDescriptorSet set;
        CHECK(vkAllocateDescriptorSets(device, &allocate, &set));
        VkDescriptorImageInfo image_info = {0, view, VK_IMAGE_LAYOUT_GENERAL};
        VkDescriptorBufferInfo buffer_info = {output, 0, VK_WHOLE_SIZE};
        VkWriteDescriptorSet writes[] = {
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 0, 0, 1, type, &image_info},
            {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, set, 1, 0, 1,
             VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 0, &buffer_info}};
        vkUpdateDescriptorSets(device, 2, writes, 0, 0);
        begin();
        if (l == 0) to_general(image.image, VK_IMAGE_ASPECT_COLOR_BIT);
        VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, l, 0, 1},
                                  .imageExtent = {lw, lh, 1}};
        vkCmdCopyBufferToImage(command, upload, image.image, VK_IMAGE_LAYOUT_GENERAL, 1, &copy);
        barrier();
        vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, 0);
        vkCmdDispatch(command, (lw + 7) / 8, (lh + 7) / 8, 1);
        submit();
        for (uint32_t y = 0; y < lh; y++)
            for (uint32_t x = 0; x < lw; x++) {
                const int hole = l == 0 && image.sparse.imageMipTailFirstLod > 0 &&
                                 y < tile.height && x >= tile.width && x < 2 * tile.width;
                const uint32_t i = y * lw + x, want = hole ? 1000 : 1 + i % 251;
                if (result[i] != want && !wrong++)
                    printf("level %u at %u,%u: %u, not %u\n", l, x, y, result[i], want);
            }
    }
    printf("wrong=%d\n", wrong);
    return wrong != 0;
}
