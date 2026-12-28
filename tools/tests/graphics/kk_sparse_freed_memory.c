/* Writes to image tiles whose memory was freed while they map it, as Direct3D 12
 * games do: other memory stays as it is and the device is not lost.
 * kk_sparse_freed_memory ROUNDS; exits with 1 if other memory changed or a tile
 * lost what was written. */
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
#define TILE 128
#define TILES 8 /* per side */
#define TILE_BYTES 65536u
#define HEAPS 4 /* a row pair of tiles each */
#define FRESH 24
#define FRESH_BYTES (1u << 20)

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
                                         .sparseResidencyImage2D = VK_TRUE};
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

int main(int argc, char **argv) {
    if (argc != 2) return 255;
    create_device();
    const VkDeviceSize image_bytes = TILES * TILES * TILE_BYTES;
    uint32_t *staging, *result;
    VkBuffer upload = mapped_buffer(image_bytes, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, &staging);
    VkBuffer download = mapped_buffer(image_bytes, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &result);
    const int rounds = atoi(argv[1]);
    int tiles_wrong = 0, memory_changed = 0;
    for (int round = 0; round < rounds; round++) {
        VkImageCreateInfo info = {
            VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0,
            VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT,
            VK_IMAGE_TYPE_2D, VK_FORMAT_R8G8B8A8_UNORM, {TILE * TILES, TILE * TILES, 1}, 1, 1,
            VK_SAMPLE_COUNT_1_BIT, VK_IMAGE_TILING_OPTIMAL,
            VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT};
        VkImage tiled;
        CHECK(vkCreateImage(device, &info, 0, &tiled));
        VkMemoryRequirements r;
        vkGetImageMemoryRequirements(device, tiled, &r);
        VkDeviceMemory heaps[HEAPS];
        VkSparseImageMemoryBind binds[HEAPS];
        for (int i = 0; i < HEAPS; i++) {
            VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0,
                                             image_bytes / HEAPS, memory_type(r.memoryTypeBits, 0)};
            CHECK(vkAllocateMemory(device, &allocate, 0, &heaps[i]));
            binds[i] = (VkSparseImageMemoryBind){
                {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0}, {0, i * TILE * TILES / HEAPS, 0},
                {TILE * TILES, TILE * TILES / HEAPS, 1}, heaps[i], 0, 0};
        }
        VkSparseImageMemoryBindInfo image_binds = {tiled, HEAPS, binds};
        VkBindSparseInfo bind = {VK_STRUCTURE_TYPE_BIND_SPARSE_INFO, .imageBindCount = 1,
                                 .pImageBinds = &image_binds};
        CHECK(vkQueueBindSparse(queue, 1, &bind, 0));
        const VkBufferImageCopy whole = {
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .imageExtent = info.extent};
        for (int pass = 0; pass < 2; pass++) {
            for (uint32_t i = 0; i < image_bytes / 4; i++)
                staging[i] = (i + pass + round * 2) * 2654435761u;
            begin();
            if (!pass) to_general(tiled, VK_IMAGE_ASPECT_COLOR_BIT);
            vkCmdCopyBufferToImage(command, upload, tiled, VK_IMAGE_LAYOUT_GENERAL, 1, &whole);
            submit();
            if (pass) break;

            /* What is allocated next may get the pages of the freed heaps. */
            for (int i = 1; i < HEAPS; i += 2) vkFreeMemory(device, heaps[i], 0);
            CHECK(vkQueueWaitIdle(queue));
        }
        VkBuffer fresh[FRESH];
        VkDeviceMemory memory[FRESH];
        uint32_t *data[FRESH];
        for (int i = 0; i < FRESH; i++) {
            VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                                              .size = FRESH_BYTES,
                                              .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
            CHECK(vkCreateBuffer(device, &buffer_info, 0, &fresh[i]));
            VkMemoryRequirements b;
            vkGetBufferMemoryRequirements(device, fresh[i], &b);
            VkMemoryAllocateInfo allocate = {
                VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, b.size,
                memory_type(b.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                                  VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
            CHECK(vkAllocateMemory(device, &allocate, 0, &memory[i]));
            CHECK(vkBindBufferMemory(device, fresh[i], memory[i], 0));
            CHECK(vkMapMemory(device, memory[i], 0, VK_WHOLE_SIZE, 0, (void **)&data[i]));
            memset(data[i], 0x5a, FRESH_BYTES);
        }
        begin();
        vkCmdCopyBufferToImage(command, upload, tiled, VK_IMAGE_LAYOUT_GENERAL, 1, &whole);
        barrier();
        vkCmdCopyImageToBuffer(command, tiled, VK_IMAGE_LAYOUT_GENERAL, download, 1, &whole);
        submit();
        tiles_wrong += memcmp(result, staging, image_bytes) != 0;
        for (int i = 0; i < FRESH; i++) {
            for (uint32_t w = 0; w < FRESH_BYTES / 4; w++) {
                if (data[i][w] == 0x5a5a5a5a) continue;
                memory_changed++;
                break;
            }
            vkDestroyBuffer(device, fresh[i], 0);
            vkFreeMemory(device, memory[i], 0);
        }
        vkDestroyImage(device, tiled, 0);
        for (int i = 0; i < HEAPS; i += 2) vkFreeMemory(device, heaps[i], 0);
    }
    printf("rounds=%d wrong=%d changed=%d\n", rounds, tiles_wrong, memory_changed);
    return tiles_wrong || memory_changed;
}
