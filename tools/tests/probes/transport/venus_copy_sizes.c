/* Sends host copies and query reads whose sizes don't match to the renderer's handlers.
 * The driver is a stand-in that only counts calls. */
#include "venus/vkr_host_copy.c"
#include "venus/vkr_query_pool.c"

static unsigned calls;
static VkDeviceSize memcpy_size;

static VkResult copy_out(VkDevice device, const VkCopyImageToMemoryInfo *info)
{
    (void)device; (void)info;
    calls++;
    return VK_SUCCESS;
}
static VkResult copy_in(VkDevice device, const VkCopyMemoryToImageInfo *info)
{
    (void)device; (void)info;
    calls++;
    return VK_SUCCESS;
}
static VkResult copy_image(VkDevice device, const VkCopyImageToImageInfo *info)
{
    (void)device; (void)info;
    calls++;
    return VK_SUCCESS;
}
static VkResult query_results(VkDevice device, VkQueryPool pool, uint32_t first, uint32_t count,
                              size_t size, void *data, VkDeviceSize stride,
                              VkQueryResultFlags flags)
{
    (void)device; (void)pool; (void)first; (void)count; (void)size; (void)data;
    (void)stride; (void)flags;
    calls++;
    return VK_SUCCESS;
}
static void layout2(VkDevice device, VkImage image, const VkImageSubresource2 *sub,
                    VkSubresourceLayout2 *layout)
{
    (void)device; (void)image; (void)sub;
    ((VkSubresourceHostMemcpySize *)layout->pNext)->size = memcpy_size;
}

static struct vkr_context ctx;
static struct vkr_device dev;
static struct vkr_image image, image2;
static struct vkr_query_pool pool;
static int failures;

static VkImage make_image(struct vkr_image *img, VkImageType type, VkFormat format,
                          uint32_t w, uint32_t h, uint32_t d, uint32_t mips, uint32_t layers)
{
    memset(img, 0, sizeof(*img));
    img->base.type = VK_OBJECT_TYPE_IMAGE;
    img->base.id = 2;
    img->base.handle.u64 = (uintptr_t)img;
    img->info = (struct vkr_image_info){type, format, {w, h, d}, mips, layers};
    return (VkImage)(uintptr_t)img;
}

static void expect(const char *name, bool accept)
{
    const bool ok = accept ? calls == 1 && !ctx.cs_fatal_error : calls == 0;
    if (!ok) {
        printf("FAIL %s: calls=%u fatal=%d\n", name, calls, ctx.cs_fatal_error);
        failures++;
    }
    calls = 0;
    ctx.cs_fatal_error = false;
}

struct copy {
    VkFormat format;
    uint32_t w, h, d, mips, layers;
    uint32_t row, height;
    VkImageAspectFlags aspect;
    uint32_t mip, base, count;
    VkOffset3D offset;
    VkExtent3D extent;
    VkHostImageCopyFlags flags;
    size_t size;
    bool accept;
};

static void run_copy(const char *name, struct copy c)
{
    static char data[64];
    VkImage handle = make_image(&image, c.d > 1 ? VK_IMAGE_TYPE_3D : VK_IMAGE_TYPE_2D, c.format,
                                c.w, c.h, c.d, c.mips, c.layers);
    const VkImageSubresourceLayers sub = {c.aspect, c.mip, c.base, c.count};
    VkCopyImageToMemoryInfoMESA out = {
        .flags = c.flags, .srcImage = handle, .memoryRowLength = c.row,
        .memoryImageHeight = c.height, .imageSubresource = sub, .imageOffset = c.offset,
        .imageExtent = c.extent,
    };
    struct vn_command_vkCopyImageToMemoryMESA read = {
        .device = (VkDevice)&dev, .pCopyImageToMemoryInfo = &out, .dataSize = c.size, .pData = data,
    };
    ctx.dispatch.dispatch_vkCopyImageToMemoryMESA(&ctx.dispatch, &read);
    expect(name, c.accept);

    VkMemoryToImageCopyMESA region = {
        .dataSize = c.size, .pData = data, .memoryRowLength = c.row,
        .memoryImageHeight = c.height, .imageSubresource = sub, .imageOffset = c.offset,
        .imageExtent = c.extent,
    };
    VkCopyMemoryToImageInfoMESA in = {
        .flags = c.flags, .dstImage = handle, .regionCount = 1, .pRegions = &region,
    };
    struct vn_command_vkCopyMemoryToImageMESA write = {
        .device = (VkDevice)&dev, .pCopyMemoryToImageInfo = &in,
    };
    ctx.dispatch.dispatch_vkCopyMemoryToImageMESA(&ctx.dispatch, &write);
    expect(name, c.accept);
}

static void run_query(const char *name, uint32_t first, uint32_t count, size_t size,
                      VkDeviceSize stride, VkQueryResultFlags flags, bool accept)
{
    static char data[64];
    struct vn_command_vkGetQueryPoolResults args = {
        .device = (VkDevice)&dev, .queryPool = (VkQueryPool)(uintptr_t)&pool, .firstQuery = first,
        .queryCount = count, .dataSize = size, .pData = data, .stride = stride, .flags = flags,
    };
    ctx.dispatch.dispatch_vkGetQueryPoolResults(&ctx.dispatch, &args);
    expect(name, accept);
}

static void run_image_copy(const char *name, VkFormat dst_format, uint32_t dst_width, bool accept)
{
    VkImageCopy2 region = {
        .srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .extent = {16, 16, 1},
    };
    VkCopyImageToImageInfo info = {
        .srcImage = make_image(&image, VK_IMAGE_TYPE_2D, VK_FORMAT_R8G8B8A8_UNORM, 16, 16, 1, 1, 1),
        .dstImage = make_image(&image2, VK_IMAGE_TYPE_2D, dst_format, dst_width, 16, 1, 1, 1),
        .regionCount = 1, .pRegions = &region,
    };
    struct vn_command_vkCopyImageToImage args = {
        .device = (VkDevice)&dev, .pCopyImageToImageInfo = &info,
    };
    ctx.dispatch.dispatch_vkCopyImageToImage(&ctx.dispatch, &args);
    expect(name, accept);
}

int main(void)
{
    ctx.dispatch.data = &ctx;
    vkr_context_init_host_copy_dispatch(&ctx);
    vkr_context_init_query_pool_dispatch(&ctx);
    char name[] = "game\nPORTWYN\x7f";
    vkr_printable_name(name);
    vkr_printable_name(NULL);
    assert(!strcmp(name, "game?PORTWYN?"));
    dev.base.type = VK_OBJECT_TYPE_DEVICE;
    dev.base.id = 1;
    dev.base.handle.u64 = (uintptr_t)&dev;
    dev.proc_table.CopyImageToMemory = copy_out;
    dev.proc_table.CopyMemoryToImage = copy_in;
    dev.proc_table.CopyImageToImage = copy_image;
    dev.proc_table.GetQueryPoolResults = query_results;
    dev.proc_table.GetImageSubresourceLayout2 = layout2;

#define RGBA VK_FORMAT_R8G8B8A8_UNORM
#define COLOR VK_IMAGE_ASPECT_COLOR_BIT
#define WHOLE(w, h) .aspect = COLOR, .count = 1, .extent = {w, h, 1}
    run_copy("exact", (struct copy){RGBA, 64, 64, 1, 1, 1, WHOLE(64, 64), .size = 16384, .accept = true});
    run_copy("one byte short", (struct copy){RGBA, 64, 64, 1, 1, 1, WHOLE(64, 64), .size = 16383});
    run_copy("large area", (struct copy){RGBA, 1024, 1024, 1, 1, 1, WHOLE(1024, 1024), .size = 16});
    /* The last row needs only its own pixels. */
    run_copy("row length", (struct copy){RGBA, 64, 64, 1, 1, 1, .row = 100, WHOLE(64, 64),
             .size = 63 * 400 + 256, .accept = true});
    run_copy("row length short", (struct copy){RGBA, 64, 64, 1, 1, 1, .row = 100, WHOLE(64, 64),
             .size = 63 * 400 + 255});
    run_copy("row length wraps", (struct copy){RGBA, 64, 64, 1, 1, 1, .row = 0x40000001, WHOLE(64, 64),
             .size = 16384});
    run_copy("BC1 small mip", (struct copy){VK_FORMAT_BC1_RGB_UNORM_BLOCK, 16, 16, 1, 5, 1,
             .aspect = COLOR, .mip = 3, .count = 1, .extent = {2, 2, 1}, .size = 8, .accept = true});
    run_copy("BC1 short", (struct copy){VK_FORMAT_BC1_RGB_UNORM_BLOCK, 16, 16, 1, 5, 1,
             WHOLE(16, 16), .size = 127});
    run_copy("array", (struct copy){RGBA, 8, 8, 1, 1, 6, .aspect = COLOR, .base = 2,
             .count = VK_REMAINING_ARRAY_LAYERS, .extent = {8, 8, 1}, .size = 1024, .accept = true});
    run_copy("array short", (struct copy){RGBA, 8, 8, 1, 1, 6, .aspect = COLOR, .base = 2,
             .count = VK_REMAINING_ARRAY_LAYERS, .extent = {8, 8, 1}, .size = 1023});
    run_copy("too many layers", (struct copy){RGBA, 8, 8, 1, 1, 6, .aspect = COLOR, .base = 2,
             .count = 5, .extent = {8, 8, 1}, .size = 1 << 20});
    run_copy("volume", (struct copy){RGBA, 8, 8, 4, 1, 1, .aspect = COLOR, .count = 1,
             .extent = {8, 8, 4}, .size = 1024, .accept = true});
    run_copy("outside", (struct copy){RGBA, 64, 64, 1, 1, 1, .aspect = COLOR, .count = 1,
             .offset = {1, 0, 0}, .extent = {64, 64, 1}, .size = 1 << 20});
    run_copy("negative offset", (struct copy){RGBA, 64, 64, 1, 1, 1, .aspect = COLOR, .count = 1,
             .offset = {-1, 0, 0}, .extent = {8, 8, 1}, .size = 1 << 20});
    run_copy("no such mip", (struct copy){RGBA, 64, 64, 1, 1, 1, .aspect = COLOR, .mip = 1, .count = 1,
             .extent = {1, 1, 1}, .size = 1 << 20});
    run_copy("stencil", (struct copy){VK_FORMAT_D32_SFLOAT_S8_UINT, 8, 8, 1, 1, 1,
             .aspect = VK_IMAGE_ASPECT_STENCIL_BIT, .count = 1, .extent = {8, 8, 1}, .size = 64,
             .accept = true});
    run_copy("both aspects", (struct copy){VK_FORMAT_D32_SFLOAT_S8_UINT, 8, 8, 1, 1, 1,
             .aspect = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT, .count = 1,
             .extent = {8, 8, 1}, .size = 1 << 20});
    run_copy("NV12 chroma", (struct copy){VK_FORMAT_G8_B8R8_2PLANE_420_UNORM, 16, 16, 1, 1, 1,
             .aspect = VK_IMAGE_ASPECT_PLANE_1_BIT, .count = 1, .extent = {8, 8, 1}, .size = 128,
             .accept = true});
    run_copy("unknown format", (struct copy){VK_FORMAT_UNDEFINED, 8, 8, 1, 1, 1, WHOLE(8, 8),
             .size = 1 << 20});
    memcpy_size = 40000;
    run_copy("memcpy", (struct copy){RGBA, 64, 64, 1, 1, 1, WHOLE(64, 64),
             .flags = VK_HOST_IMAGE_COPY_MEMCPY, .size = 40000, .accept = true});
    run_copy("memcpy short", (struct copy){RGBA, 64, 64, 1, 1, 1, WHOLE(64, 64),
             .flags = VK_HOST_IMAGE_COPY_MEMCPY, .size = 39999});

    run_image_copy("image", VK_FORMAT_B8G8R8A8_UNORM, 16, true);
    run_image_copy("image outside", VK_FORMAT_B8G8R8A8_UNORM, 8, false);
    run_image_copy("image block size", VK_FORMAT_R32G32B32A32_SFLOAT, 16, false);

    pool.base.type = VK_OBJECT_TYPE_QUERY_POOL;
    pool.base.id = 3;
    pool.base.handle.u64 = (uintptr_t)&pool;
    pool.query_count = 8;
    pool.value_count = 2;
#define WAIT64 (VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT)
#define AVAIL VK_QUERY_RESULT_WITH_AVAILABILITY_BIT
    run_query("queries", 0, 8, 128, 16, WAIT64, true);
    run_query("queries short", 0, 8, 127, 16, WAIT64, false);
    run_query("availability", 0, 8, 192, 24, WAIT64 | AVAIL, true);
    run_query("availability short", 0, 8, 128, 16, WAIT64 | AVAIL, false);
    run_query("32-bit", 4, 4, 32, 8, 0, true);
    run_query("past the pool", 4, 5, 1 << 20, 8, 0, false);
    run_query("stride wraps", 0, 3, 64, UINT64_MAX / 2 + 1, WAIT64, false);

    if (!failures)
        puts("host copy and query sizes passed");
    return failures != 0;
}
