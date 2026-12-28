"""Exercise the isolated VKD3D stage cache with a counting compiler."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PATCH = ROOT / "patches/proton-exp11/0032-vkd3d-reuse-independent-stages.patch"
HEADER = "libs/vkd3d/portwyn_stage_cache.h"

# Only fields read by the header need stand-ins. The real structs and compiler
# are checked together by the ARM64EC candidate build and live cache comparison.
TEST = r"""
#include <assert.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define VKD3D_CONFIG_FLAG_IS_SET(x) false
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
#define VK_SHADER_STAGE_VERTEX_BIT 1
#define VK_SHADER_STAGE_FRAGMENT_BIT 16
#define VKD3D_NO_SWIZZLE 0xe4u
#define VKD3D_SHADER_PARAMETER_NAME_RASTERIZER_SAMPLE_COUNT 1
#define VKD3D_SHADER_PARAMETER_TYPE_IMMEDIATE_CONSTANT 2
#define VKD3D_SHADER_PARAMETER_DATA_TYPE_UINT32 3
#define VKD3D_SHADER_META_FLAG_REPLACED 8
#define vkd3d_calloc calloc
#define vkd3d_malloc malloc
#define vkd3d_free free
typedef int32_t LONG;
#define InterlockedIncrement(x) __atomic_add_fetch((x), 1, __ATOMIC_SEQ_CST)
#define InterlockedDecrement(x) __atomic_sub_fetch((x), 1, __ATOMIC_SEQ_CST)

/* Model a codec that only packs zero-filled tails. The independent DLL
 * tests exercise the pinned VKD3D codec on real SPIR-V. */
#ifdef TEST_PINNED_CODEC
#include "codec.h"
#else
static size_t vkd3d_compute_size_varint(const uint32_t *words, size_t count)
{
    for (size_t i = 1; i < count; ++i)
        if (words[i]) return 5 * count;
    return sizeof(*words);
}
static uint8_t *vkd3d_encode_varint(uint8_t *data, const uint32_t *words, size_t count)
{
    assert(count > 1);
    memcpy(data, words, sizeof(*words));
    return data + sizeof(*words);
}
static bool vkd3d_decode_varint(uint32_t *words, size_t count, const uint8_t *data, size_t size)
{
    if (size != sizeof(*words)) return false;
    memset(words, 0, count * sizeof(*words));
    memcpy(words, data, size);
    return true;
}
#endif

struct d3d12_device { struct portwyn_stage_cache *portwyn_stages; };
struct vkd3d_shader_code { const void *code; size_t size; struct { unsigned flags; } meta; };
struct vkd3d_shader_code_debug { const char *name; };
struct vkd3d_shader_descriptor_binding { unsigned slot; };
struct vkd3d_shader_interface_info {
    unsigned stage, binding_count, push_constant_buffer_count;
    const void *xfb_info, *stage_input_map, *stage_output_map, *root_signature_blob, *root_parameter_mappings;
    const struct vkd3d_shader_descriptor_binding *push_constant_ubo_binding, *offset_buffer_binding;
    const unsigned *bindings, *push_constant_buffers;
};
struct vkd3d_shader_parameter {
    unsigned name, type, data_type;
    struct {unsigned u32;} immediate_constant;
};
struct vkd3d_shader_compile_arguments {
    unsigned parameter_count, output_swizzle_count;
    const struct vkd3d_shader_parameter *parameters;
    const unsigned *output_swizzles;
    bool dual_source_blending;
    bool *portwyn_sample_count_unused;
};
static bool vkd3d_get_env_var(const char *name, char *out, size_t len)
{
    const char *value = getenv(name);
    if (value) snprintf(out, len, "%s", value);
    return !!value;
}
static void vkd3d_shader_free_shader_code(struct vkd3d_shader_code *code)
{
    free((void *)code->code);
}

static _Thread_local unsigned calls;
static _Thread_local bool concurrent;
static bool fail, unused_samples;
static bool noisy;
static size_t result_size = sizeof(unsigned);
static int vkd3d_shader_compile_dxbc(const struct vkd3d_shader_code *input, struct vkd3d_shader_code *out,
        struct vkd3d_shader_code_debug *debug, int options, const struct vkd3d_shader_interface_info *iface,
        const struct vkd3d_shader_compile_arguments *args)
{
    (void)input; (void)debug; (void)options; (void)iface; (void)args;
    ++calls;
    if (fail) return -1;
    if (args->portwyn_sample_count_unused)
        *args->portwyn_sample_count_unused = unused_samples;
    unsigned *data = calloc(1, result_size);
    if (noisy) memset(data, 255, result_size);
    *data = concurrent ? *(const unsigned *)input->code : calls;
    out->code = data;
    out->size = result_size;
    out->meta.flags = 1;
    return 0;
}
#include "libs/vkd3d/portwyn_stage_cache.h"

static void *compile_many(void *arg)
{
    struct portwyn_stage_cache *cache = arg;
    struct vkd3d_shader_descriptor_binding ubo = {5}, offset = {6};
    struct vkd3d_shader_interface_info iface = { .stage = 1,
        .push_constant_ubo_binding = &ubo, .offset_buffer_binding = &offset };
    struct vkd3d_shader_compile_arguments args = {0};
    concurrent = true;
    for (unsigned i = 0; i < 4096; i++)
    {
        /* Alternate common hot keys with enough unique keys to wrap the ring. */
        unsigned src = (i & 1) ? i : i % 16;
        struct vkd3d_shader_code input = {.code = &src, .size = sizeof(src)}, result;
        assert(!portwyn_compile_stage(cache, &input, &result, NULL, &iface, &args));
        assert(result.size == result_size && *(unsigned *)result.code == src);
        *(unsigned *)result.code = ~src;
        vkd3d_shader_free_shader_code(&result);
    }
    return NULL;
}

int main(void)
{
    unsigned src = 0, bindings = 1, other = 1, swizzle = 3, constant = 4;
    struct vkd3d_shader_parameter parameter = {1, 2, 3, {2}};
    struct vkd3d_shader_descriptor_binding ubo = {5}, offset = {6};
    struct vkd3d_shader_interface_info iface = { .stage = 1, .binding_count = 1, .bindings = &bindings,
        .push_constant_buffers = &constant, .push_constant_buffer_count = 1,
        .push_constant_ubo_binding = &ubo, .offset_buffer_binding = &offset };
    struct vkd3d_shader_compile_arguments args = {1, 1, &parameter, &swizzle, false, NULL};
    struct vkd3d_shader_code input = {.code = &src, .size = sizeof(src)}, result;
    struct d3d12_device a, b;
    unsetenv("VKD3D_SHADER_DUMP_PATH");
    unsetenv("VKD3D_SHADER_OVERRIDE");
    unsetenv("PORTWYN_VKD3D_STAGE_CACHE");
    portwyn_stage_cache_init(&a);
    assert(!a.portwyn_stages);
    setenv("PORTWYN_VKD3D_STAGE_CACHE", "1", 1);
    unsetenv("VN_PORTWYN_DRAW_SKIP");
    portwyn_stage_cache_init(&a);
    assert(!a.portwyn_stages);
    setenv("VN_PORTWYN_DRAW_SKIP", "1", 1);
    portwyn_stage_cache_init(&a);
    assert(!a.portwyn_stages);
    setenv("VN_PORTWYN_DRAW_SKIP", "0", 1);
    setenv("VKD3D_SHADER_OVERRIDE", "debug", 1);
    portwyn_stage_cache_init(&a);
    assert(!a.portwyn_stages);
    unsetenv("VKD3D_SHADER_OVERRIDE");
    portwyn_stage_cache_init(&a);
    portwyn_stage_cache_init(&b);
    assert(a.portwyn_stages && b.portwyn_stages);
#define CHECK(dev, expected) do { \
        assert(!portwyn_compile_stage((dev).portwyn_stages, &input, &result, NULL, &iface, &args)); \
        assert(result.meta.flags == 1 && *(unsigned *)result.code == (expected)); \
        *(unsigned *)result.code = 0; \
        vkd3d_shader_free_shader_code(&result); \
    } while (0)
    CHECK(a, 1);
    iface.bindings = &other;
    CHECK(a, 1);
    CHECK(b, 2);
    ++other; CHECK(a, 3);
    ++parameter.immediate_constant.u32; CHECK(a, 4);
    ++swizzle; CHECK(a, 5);
    ++constant; CHECK(a, 6);
    ++ubo.slot; CHECK(a, 7);
    ++offset.slot; CHECK(a, 8);
    args.dual_source_blending = true; CHECK(a, 9);
    iface.stage = 16; CHECK(a, 10);
    unsigned padded[] = {swizzle, VKD3D_NO_SWIZZLE, VKD3D_NO_SWIZZLE};
    args.output_swizzles = padded;
    args.output_swizzle_count = 3;
    CHECK(a, 10);
    args.output_swizzles = &swizzle;
    args.output_swizzle_count = 1;
    iface.stage_input_map = &a; CHECK(a, 11); CHECK(a, 12);
    iface.stage_input_map = NULL; CHECK(a, 10);
    iface.stage = 32; CHECK(a, 13); CHECK(a, 14);
    ++src;
    iface.stage = 1;
    fail = true;
    assert(portwyn_compile_stage(a.portwyn_stages, &input, &result, NULL, &iface, &args) < 0);
    fail = false; CHECK(a, 16); CHECK(a, 16);
    for (src = 2; src < 270; ++src) CHECK(a, src + 15);
    assert(a.portwyn_stages->count == 256);
    src = 1; CHECK(a, 285);
    noisy = true;
    result_size = 1024 * 1024;
    for (src = 270; src < 304; ++src) CHECK(a, src + 16);
    assert(a.portwyn_stages->bytes <= PORTWYN_STAGE_BUDGET && a.portwyn_stages->count == 19);
    src = 303; CHECK(a, 319);
    noisy = false;
    result_size = sizeof(unsigned);
    iface.stage = 16;
    args.output_swizzles = padded;
    args.output_swizzle_count = 3;
    padded[0] = VKD3D_NO_SWIZZLE;
    CHECK(a, 320);
    args.output_swizzle_count = 0; CHECK(a, 320);
    args.output_swizzle_count = 3;
    padded[1] = swizzle; CHECK(a, 321);
    padded[1] = VKD3D_NO_SWIZZLE;
    padded[0] = swizzle; CHECK(a, 322);
    unused_samples = true;
    ++src;
    parameter.immediate_constant.u32 = 1; CHECK(a, 323);
    parameter.immediate_constant.u32 = 2; CHECK(a, 323);
    parameter.name = 8; CHECK(a, 324);
    parameter.immediate_constant.u32 = 4; CHECK(a, 325);
    parameter.name = 1; parameter.type = 9; CHECK(a, 326);
    parameter.immediate_constant.u32 = 8; CHECK(a, 327);
    /* A lookup owns a reference while the unlocked decoder runs. */
    result_size = 8192;
    ++src;
    CHECK(b, 328);
    CHECK(b, 328);
    struct portwyn_stage_entry *saved = b.portwyn_stages->ring[1];
    assert(saved->stored_size < saved->spirv.size && saved->refcount == 1);
    saved->stored_size--;
    CHECK(b, 329); /* Failed decode falls back to the compiler and drops the lookup ref. */
    assert(saved->refcount == 1);
    saved->stored_size++;
    CHECK(b, 328);
    InterlockedIncrement(&saved->refcount);
    while (b.portwyn_stages->count) portwyn_stage_evict(b.portwyn_stages);
    assert(!b.portwyn_stages->bytes && saved->refcount == 1);
    assert(portwyn_stage_restore(&result, saved));
    assert(result.size == 8192 && *(unsigned *)result.code == 328);
    vkd3d_shader_free_shader_code(&result);
    saved->stored_size--;
    assert(!portwyn_stage_restore(&result, saved));
    portwyn_stage_release(saved);
    pthread_t threads[4];
    for (unsigned i = 0; i < ARRAY_SIZE(threads); i++)
        assert(!pthread_create(&threads[i], NULL, compile_many, b.portwyn_stages));
    for (unsigned i = 0; i < ARRAY_SIZE(threads); i++)
        assert(!pthread_join(threads[i], NULL));
    assert(b.portwyn_stages->count == 256 && b.portwyn_stages->bytes <= PORTWYN_STAGE_BUDGET);
    portwyn_stage_cache_cleanup(&a);
    portwyn_stage_cache_cleanup(&b);
    return 0;
}
"""


class StageCacheTests(unittest.TestCase):
    def test_key_ownership_bypasses_and_eviction(self):
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run(["git", "apply", f"--include={HEADER}", PATCH], cwd=directory, check=True)
            (Path(directory) / "test.c").write_text(TEST)
            subprocess.run([os.environ.get("CC", "cc"), "-std=gnu11", "-Wall", "-Wextra",
                            "-Werror", "-pthread", "test.c", "-o", "test"], cwd=directory, check=True)
            subprocess.run(["./test"], cwd=directory, check=True)
