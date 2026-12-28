/* Copies between images of different formats, types, sizes and planes, compared
 * with a copy in memory. Every byte of both images is checked, and the buffer
 * update recorded after each copy: a copy that needs more staging memory than
 * it asked for overwrites it.
 * kk_image_copies SEED COUNT; exits with 1 if anything is wrong. */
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
#define BUFFER_SIZE (8u << 20)
/* Bits set in every 4-byte texel, for drivers that keep the value and not the bits. */
#ifndef SET_BITS
#define SET_BITS 0
#endif

static VkDevice device;
static VkPhysicalDevice physical;
static VkQueue queue;
static VkCommandBuffer command;

struct format {
    VkFormat format;
    uint32_t bytes, block;
    bool depth_values;
};
/* Formats that can be copied to each other, by the size of a block */
static const struct format formats[] = {
    {VK_FORMAT_R8_UNORM, 1, 1},
    {VK_FORMAT_R8_UINT, 1, 1},
    {VK_FORMAT_R8G8_UNORM, 2, 1},
    {VK_FORMAT_R16_UINT, 2, 1},
    {VK_FORMAT_R16_SFLOAT, 2, 1},
    {VK_FORMAT_R8G8B8A8_UNORM, 4, 1},
    {VK_FORMAT_R8G8B8A8_SRGB, 4, 1},
    {VK_FORMAT_B8G8R8A8_UNORM, 4, 1},
    {VK_FORMAT_A2B10G10R10_UNORM_PACK32, 4, 1},
    {VK_FORMAT_B10G11R11_UFLOAT_PACK32, 4, 1},
    {VK_FORMAT_E5B9G9R9_UFLOAT_PACK32, 4, 1},
    {VK_FORMAT_R16G16_SFLOAT, 4, 1},
    {VK_FORMAT_R32_UINT, 4, 1},
    {VK_FORMAT_R32_SFLOAT, 4, 1},
    {VK_FORMAT_R16G16B16A16_UNORM, 8, 1},
    {VK_FORMAT_R16G16B16A16_SFLOAT, 8, 1},
    {VK_FORMAT_R32G32_UINT, 8, 1},
    {VK_FORMAT_BC1_RGBA_UNORM_BLOCK, 8, 4},
    {VK_FORMAT_BC1_RGBA_SRGB_BLOCK, 8, 4},
    {VK_FORMAT_BC4_UNORM_BLOCK, 8, 4},
    {VK_FORMAT_R32G32B32A32_UINT, 16, 1},
    {VK_FORMAT_R32G32B32A32_SFLOAT, 16, 1},
    {VK_FORMAT_BC3_UNORM_BLOCK, 16, 4},
    {VK_FORMAT_BC7_UNORM_BLOCK, 16, 4},
    {VK_FORMAT_BC7_SRGB_BLOCK, 16, 4},
};
static const struct format depth_planes[] = {{VK_FORMAT_D32_SFLOAT_S8_UINT, 4, 1, true},
                                             {VK_FORMAT_D32_SFLOAT_S8_UINT, 1, 1}};

struct image {
    VkImage image;
    VkDeviceMemory memory;
    VkImageType type;
    bool planes;
    const struct format *format; /* one per plane */
    VkExtent3D extent;
    uint32_t levels, layers;
    uint8_t *model[2]; /* one per plane */
    uint32_t size[2];
};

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

static uint32_t minify(uint32_t size, uint32_t level) { return MAX(size >> level, 1); }

struct level {
    uint32_t width, height, depth;   /* texels */
    uint32_t columns, rows, offset;  /* blocks; bytes to the level's first slice */
};
static struct level get_level(const struct image *i, int plane, uint32_t level) {
    const struct format *f = &i->format[plane];
    struct level l = {0};
    for (uint32_t n = 0; n <= level; n++) {
        l.offset += l.columns * l.rows * f->bytes * l.depth * i->layers;
        l.width = minify(i->extent.width, n);
        l.height = minify(i->extent.height, n);
        l.depth = minify(i->extent.depth, n);
        l.columns = (l.width + f->block - 1) / f->block;
        l.rows = (l.height + f->block - 1) / f->block;
    }
    return l;
}
static uint8_t *block(const struct image *i, int plane, uint32_t level, uint32_t slice, uint32_t x,
                      uint32_t y) {
    struct level l = get_level(i, plane, level);
    return i->model[plane] + l.offset + ((slice * l.rows + y) * l.columns + x) *
                                            i->format[plane].bytes;
}
static VkImageAspectFlags aspect(const struct image *i, int plane) {
    if (!i->planes) return VK_IMAGE_ASPECT_COLOR_BIT;
    return plane ? VK_IMAGE_ASPECT_STENCIL_BIT : VK_IMAGE_ASPECT_DEPTH_BIT;
}

/* With `like`, a format that can be copied to or from that plane. */
static struct image create(const struct image *like, int like_plane) {
    struct image i = {.planes = like ? like->planes && rnd(3) : rnd(4) == 0};
    if (i.planes) {
        i.format = depth_planes;
    } else {
        do
            i.format = &formats[rnd(COUNT(formats))];
        while (like && i.format->bytes != like->format[like_plane].bytes);
    }
    i.type = i.planes || i.format->block > 1 ? VK_IMAGE_TYPE_2D : (VkImageType)rnd(3);
    if (i.format->block > 1 && rnd(3) == 0) i.type = VK_IMAGE_TYPE_3D;
    i.extent = (VkExtent3D){1 + rnd(40), i.type ? 1 + rnd(40) : 1, 1};
    i.layers = 1;
    if (i.type == VK_IMAGE_TYPE_3D)
        i.extent.depth = 1 + rnd(12);
    else
        i.layers = 1 + rnd(6);
    uint32_t most = 1;
    while (MAX(MAX(i.extent.width, i.extent.height), i.extent.depth) >> most) most++;
    i.levels = 1 + rnd(MIN(most, 4));
    VkImageCreateInfo info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, 0,
                              !i.planes && rnd(2) ? VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT : 0, i.type,
                              i.format->format, i.extent, i.levels, i.layers, VK_SAMPLE_COUNT_1_BIT,
                              VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_USAGE_TRANSFER_SRC_BIT |
                                                           VK_IMAGE_USAGE_TRANSFER_DST_BIT};
    if (rnd(2)) info.usage |= VK_IMAGE_USAGE_SAMPLED_BIT;
    if (i.planes) info.usage |= VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
    CHECK(vkCreateImage(device, &info, 0, &i.image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, i.image, &r);
    VkMemoryAllocateInfo allocate = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size,
                                     memory_type(r.memoryTypeBits, 0)};
    CHECK(vkAllocateMemory(device, &allocate, 0, &i.memory));
    CHECK(vkBindImageMemory(device, i.image, i.memory, 0));
    for (int p = 0; p <= i.planes; p++) {
        struct level last = get_level(&i, p, i.levels - 1);
        i.size[p] = last.offset + last.columns * last.rows * i.format[p].bytes * last.depth *
                                      i.layers;
        i.model[p] = malloc(i.size[p]);
        for (uint32_t n = 0; n < i.size[p]; n++) i.model[p][n] = rnd(256);
        if (i.format[p].depth_values)
            for (uint32_t n = 0; n < i.size[p] / 4; n++)
                ((float *)i.model[p])[n] = rnd(65536) / 65536.0f;
        /* B10G11R11 has only one NaN: keep an exponent bit of each channel clear. */
        if (i.format[p].bytes == 4)
            for (uint32_t n = 0; n < i.size[p] / 4; n++) {
                uint32_t *texel = (uint32_t *)i.model[p] + n;
                *texel = (*texel & ~(1u << 6 | 1u << 17 | 1u << 27)) | SET_BITS;
            }
    }
    return i;
}

static void destroy(struct image *i) {
    vkDestroyImage(device, i->image, 0);
    vkFreeMemory(device, i->memory, 0);
    free(i->model[0]);
    free(i->model[1]);
}

static void barrier(void) {
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                           VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
}

/* Every level of every plane, to or from the buffer; returns the end. */
static uint32_t transfer(const struct image *i, VkBuffer buffer, uint32_t offset, bool upload) {
    for (int p = 0; p <= i->planes; p++) {
        for (uint32_t n = 0; n < i->levels; n++) {
            struct level l = get_level(i, p, n);
            VkBufferImageCopy copy = {.bufferOffset = offset + l.offset,
                                      .imageSubresource = {aspect(i, p), n, 0, i->layers},
                                      .imageExtent = {l.width, l.height, l.depth}};
            if (upload)
                vkCmdCopyBufferToImage(command, buffer, i->image, VK_IMAGE_LAYOUT_GENERAL, 1, &copy);
            else
                vkCmdCopyImageToBuffer(command, i->image, VK_IMAGE_LAYOUT_GENERAL, buffer, 1, &copy);
        }
        offset = (offset + i->size[p] + 15) & ~15u;
    }
    return offset;
}

static uint32_t slices(const struct image *i, uint32_t level) {
    return i->type == VK_IMAGE_TYPE_3D ? minify(i->extent.depth, level) : i->layers;
}

/* A start and a length in blocks, given what both levels have. The length in
 * texels has to end on a block or at the edge in each compressed image. */
static bool span(uint32_t src_texels, uint32_t src_block, uint32_t dst_texels, uint32_t dst_block,
                 uint32_t *src_at, uint32_t *dst_at, uint32_t *blocks, uint32_t *texels) {
    const uint32_t src_count = (src_texels + src_block - 1) / src_block;
    const uint32_t dst_count = (dst_texels + dst_block - 1) / dst_block;
    *blocks = 1 + rnd(MIN(src_count, dst_count));
    if (rnd(3) == 0) *blocks = MIN(src_count, dst_count);
    *src_at = rnd(src_count - *blocks + 1);
    *dst_at = rnd(dst_count - *blocks + 1);
    *texels = MIN(*blocks * src_block, src_texels - *src_at * src_block);
    if (src_block == 1 || dst_block == 1) return true;
    const uint32_t left = dst_texels - *dst_at * dst_block;
    return *texels <= left && (*texels % dst_block == 0 || *texels == left);
}

static bool make_region(const struct image *src, const struct image *dst, int src_plane,
                        int dst_plane, bool both, VkImageCopy *out) {
    const uint32_t src_level = rnd(src->levels), dst_level = rnd(dst->levels);
    if (src == dst && src_plane == dst_plane && src_level == dst_level) return false;
    const struct level s = get_level(src, src_plane, src_level);
    const struct level d = get_level(dst, dst_plane, dst_level);
    const uint32_t src_block = src->format[src_plane].block;
    const uint32_t dst_block = dst->format[dst_plane].block;
    uint32_t sx, sy, dx, dy, w, h, wt, ht;
    if (!span(s.width, src_block, d.width, dst_block, &sx, &dx, &w, &wt) ||
        !span(s.height, src_block, d.height, dst_block, &sy, &dy, &h, &ht))
        return false;
    const uint32_t src_slices = slices(src, src_level), dst_slices = slices(dst, dst_level);
    const uint32_t count = 1 + rnd(MIN(src_slices, dst_slices));
    const uint32_t sz = rnd(src_slices - count + 1), dz = rnd(dst_slices - count + 1);
    const bool src_3d = src->type == VK_IMAGE_TYPE_3D, dst_3d = dst->type == VK_IMAGE_TYPE_3D;
    const VkImageAspectFlags all = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
    *out = (VkImageCopy){
        .srcSubresource = {both ? all : aspect(src, src_plane), src_level, src_3d ? 0 : sz,
                           src_3d ? 1 : count},
        .srcOffset = {sx * src_block, sy * src_block, src_3d ? sz : 0},
        .dstSubresource = {both ? all : aspect(dst, dst_plane), dst_level, dst_3d ? 0 : dz,
                           dst_3d ? 1 : count},
        .dstOffset = {dx * dst_block, dy * dst_block, dst_3d ? dz : 0},
        .extent = {wt, ht, src_3d || dst_3d ? count : 1},
    };
    const uint32_t bytes = src->format[src_plane].bytes;
    for (int p = 0; p <= both; p++) {
        const int from = both ? p : src_plane, to = both ? p : dst_plane;
        const uint32_t size = both ? src->format[p].bytes : bytes;
        for (uint32_t z = 0; z < count; z++)
            for (uint32_t y = 0; y < h; y++)
                memcpy(block(dst, to, dst_level, dz + z, dx, dy + y),
                       block(src, from, src_level, sz + z, sx, sy + y), w * size);
    }
    return true;
}

static const char *type_name(const struct image *i) {
    static const char *const names[] = {"1D", "2D", "3D"};
    return names[i->type];
}

int main(int argc, char **argv) {
    if (argc != 3) return 255;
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
    /* Copies between color and depth or stencil */
    VkPhysicalDeviceMaintenance8FeaturesKHR maintenance8 = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_8_FEATURES_KHR, .maintenance8 = VK_TRUE};
    const char *extension = VK_KHR_MAINTENANCE_8_EXTENSION_NAME;
    VkPhysicalDeviceFeatures features = {.textureCompressionBC = VK_TRUE};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &maintenance8,
                                      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                                      .enabledExtensionCount = 1,
                                      .ppEnabledExtensionNames = &extension,
                                      .pEnabledFeatures = &features};
    CHECK(vkCreateDevice(physical, &device_info, 0, &device));
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = BUFFER_SIZE,
                                      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                                               VK_BUFFER_USAGE_TRANSFER_SRC_BIT};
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
    uint8_t *data;
    CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)&data));
    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0,
                                         VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(device, &pool_info, 0, &pool));
    VkCommandBufferAllocateInfo command_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0,
                                                pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    CHECK(vkAllocateCommandBuffers(device, &command_info, &command));

    /* What a wrong case was: across types, planes, blocks, only a new format, or none of it. */
    enum { TYPES, PLANES, BLOCKS, FORMATS, SAME, KINDS };
    static const char *const kinds[KINDS] = {"3D or type change", "one plane", "block formats",
                                             "format change", "same format"};
    int cases[KINDS] = {0}, wrong[KINDS] = {0}, overwritten = 0, shown = 0;
    static uint32_t update[UPDATE_WORDS];
    memset(update, 0x11, sizeof(update));
    const uint32_t seed = atoi(argv[1]), count = atoi(argv[2]);
    for (uint32_t c = 0; c < count; c++) {
        random_state = (seed * 1000003 + c) * 2654435761u;
        struct image images[2] = {create(0, 0)};
        const int plane = images[0].planes ? rnd(2) : 0;
        const bool inside = rnd(6) == 0;
        images[1] = inside ? images[0] : create(&images[0], plane);
        struct image *src = &images[0], *dst = inside ? src : &images[1];
        if (!inside && rnd(2)) src = &images[1], dst = &images[0];

        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(command, &begin));
        uint32_t offset = 0;
        for (int i = 0; i < 2 - inside; i++) {
            VkImageAspectFlags aspects = aspect(&images[i], 0) | aspect(&images[i], 1);
            VkImageMemoryBarrier general = {
                VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_MEMORY_WRITE_BIT,
                VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, 0, images[i].image,
                {aspects, 0, images[i].levels, 0, images[i].layers}};
            vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                 VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &general);
            for (int p = 0; p <= images[i].planes; p++) {
                memcpy(data + offset, images[i].model[p], images[i].size[p]);
                if (p) continue;
                uint32_t next = transfer(&images[i], buffer, offset, true);
                if (images[i].planes)
                    memcpy(data + ((offset + images[i].size[0] + 15) & ~15u), images[i].model[1],
                           images[i].size[1]);
                offset = next;
                break;
            }
        }
        barrier();

        /* Several regions of one command: levels of the target that differ */
        VkImageCopy regions[4];
        uint32_t region_count = 0, levels_used = 0, sources_used = 0;
        for (int i = 0; i < 40 && region_count < 1 + c % 4; i++) {
            const bool planes = src->planes && dst->planes;
            const bool both = planes && !inside && rnd(3) == 0;
            const int src_plane = both ? 0 : src->planes ? plane : 0;
            const int dst_plane = both ? 0 : dst->planes ? plane : 0;
            const uint32_t before = random_state;
            const uint32_t source = rnd(src->levels), target = rnd(dst->levels);
            random_state = before;
            if (levels_used >> target & 1 ||
                (inside && (sources_used >> target & 1 || levels_used >> source & 1)))  {
                rnd(2);
                continue;
            }
            if (!make_region(src, dst, src_plane, dst_plane, both, &regions[region_count]))
                continue;
            levels_used |= 1u << target;
            sources_used |= 1u << source;
            region_count++;
        }
        if (region_count)
            vkCmdCopyImage(command, src->image, VK_IMAGE_LAYOUT_GENERAL, dst->image,
                           VK_IMAGE_LAYOUT_GENERAL, region_count, regions);
        const uint32_t update_at = BUFFER_SIZE - sizeof(update);
        vkCmdUpdateBuffer(command, buffer, update_at, sizeof(update), update);
        barrier();
        uint32_t back = BUFFER_SIZE / 2;
        for (int i = 0; i < 2 - inside; i++) back = transfer(&images[i], buffer, back, false);
        if (offset > BUFFER_SIZE / 2 || back > update_at) return 255;
        CHECK(vkEndCommandBuffer(command));
        VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
                               .pCommandBuffers = &command};
        CHECK(vkQueueSubmit(queue, 1, &submit, 0));
        CHECK(vkQueueWaitIdle(queue));

        uint32_t bad = 0;
        back = BUFFER_SIZE / 2;
        for (int i = 0; i < 2 - inside; i++) {
            for (int p = 0; p <= images[i].planes; p++) {
                for (uint32_t b = 0; b < images[i].size[p]; b++)
                    bad += data[back + b] != images[i].model[p][b];
                back = (back + images[i].size[p] + 15) & ~15u;
            }
        }
        const bool spoiled = memcmp(data + update_at, update, sizeof(update)) != 0;
        const int kind = src->type != dst->type || src->type == VK_IMAGE_TYPE_3D ? TYPES
                         : src->planes || dst->planes                            ? PLANES
                         : src->format->block > 1 || dst->format->block > 1      ? BLOCKS
                         : src->format != dst->format                            ? FORMATS
                                                                                 : SAME;
        cases[kind]++;
        wrong[kind] += bad || spoiled;
        overwritten += spoiled;
        if ((bad || spoiled) && shown++ < 8)
            printf("case %u: %s format %d to %s format %d, %u regions, first %ux%ux%u: %u bytes "
                   "wrong%s\n", c, type_name(src), src->format->format, type_name(dst),
                   dst->format->format, region_count, regions[0].extent.width,
                   regions[0].extent.height,
                   MAX(regions[0].extent.depth, regions[0].srcSubresource.layerCount), bad,
                   spoiled ? ", next update overwritten" : "");
        destroy(&images[0]);
        if (!inside) destroy(&images[1]);
    }
    int total = 0;
    for (int k = 0; k < KINDS; k++) {
        printf("%s: %d of %d wrong\n", kinds[k], wrong[k], cases[k]);
        total += wrong[k];
    }
    printf("cases=%u wrong=%d overwritten=%d\n", count, total, overwritten);
    return total != 0;
}
