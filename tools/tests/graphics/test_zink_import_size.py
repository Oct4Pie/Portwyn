"""Run zink's real import path against an exporter with a smaller object."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

SOURCE = ROOT / "build/upstream/mesa-guest-stable-20261009"
PATCH = ROOT / "patches/mesa/0045-zink-import-size.patch"
BO = "src/gallium/drivers/zink/zink_bo.c"
RESOURCE = "src/gallium/drivers/zink/zink_resource.c"
OBJECTS = "src/mesa/main/externalobjects.c"

PRELUDE = r"""
#include <assert.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#define ZINK_ALLOC_NO_SUBALLOC 2
#define ZINK_ALLOC_EXACT_SIZE 4
#define ZINK_EXTERNAL_MEMORY_HANDLE 1
#define WINSYS_HANDLE_TYPE_FD 1
#define ZINK_HEAP_DEVICE_LOCAL_VISIBLE 1
#define MAP_ALIGN 16384u
#define align64(v, a) (((uint64_t)(v) + (a) - 1) & ~(uint64_t)((a) - 1))
enum zink_alloc_flag { ZINK_ALLOC_NONE };
struct winsys_handle { int type, handle; uint64_t size; };
struct pipe_resource { uint32_t width0; };
struct pipe_screen {
   void *(*memobj_create_from_handle)(struct pipe_screen *, struct winsys_handle *, bool);
};
struct gl_context { struct { struct pipe_screen *screen; } *pipe; };
struct gl_memory_object { bool Dedicated; void *memory; };
typedef uint64_t GLuint64;
static struct winsys_handle imported;
static void *create(struct pipe_screen *s, struct winsys_handle *w, bool d)
{ (void)s; (void)d; imported = *w; return &imported; }
#define close(fd) ((void)(fd))
"""

MAIN = r"""
static uint64_t allocated(uint64_t object, uint32_t width, uint64_t required, bool is_buffer)
{
   struct pipe_screen screen = {create};
   __typeof__(*((struct gl_context *)0)->pipe) pipe = {&screen};
   struct gl_context ctx = {&pipe};
   struct gl_memory_object memory = {0};
   import_memoryobj_fd(&ctx, &memory, object, 3);
   return allocation_size(&imported, width, required, is_buffer);
}
int main(void)
{
   const uint64_t mib = 1 << 20;
   /* The buffer needs 32 bytes more, rounded up to 256. */
   assert(allocated(64 * mib, 64 * mib, 64 * mib + 256, true) == 64 * mib);
   assert(allocated(1536, 1536, 1792, true) == 1536);
   /* An exporter that asked for the requirement. */
   assert(allocated(64 * mib + 256, 64 * mib, 64 * mib + 256, true) == 64 * mib + 256);
   assert(allocated(8 * mib, 1024, 4 * mib, false) == 8 * mib);
   /* Too small: the driver decides, with the size zink needs. */
   assert(allocated(4096, 64 * mib, 64 * mib + 256, true) == 64 * mib + MAP_ALIGN);
   assert(allocated(2 * mib, 1024, 4 * mib, false) == 4 * mib);
   return 0;
}
"""


def sources(patched):
    texts = {}
    with tempfile.TemporaryDirectory() as directory:
        for path in (BO, RESOURCE, OBJECTS):
            target = Path(directory) / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(subprocess.check_output(
                ["git", "-C", str(SOURCE), "show", "HEAD:" + path]))
        if patched:
            subprocess.run(["git", "apply", *("--include=" + p for p in (BO, RESOURCE, OBJECTS)),
                            str(PATCH)], cwd=directory, check=True)
        for path in (BO, RESOURCE, OBJECTS):
            texts[path] = (Path(directory) / path).read_text()
    return texts


def between(text, start, end):
    first = text.index(start)
    return text[first:text.index(end, first)]


def program(texts):
    imports = "static void\n" + between(texts[OBJECTS], "import_memoryobj_fd(", "\n}\n") + "\n}\n"
    resource = texts[RESOURCE]
    resource = resource[resource.index("\nallocate_bo("):]
    # What allocate_bo decides after it picked the heap, and its call.
    tail = between(resource, "UINT32_MAX);\n   }\n", "   while (1) {")
    tail = tail.removeprefix("UINT32_MAX);\n   }\n")
    call = between(resource, "zink_bo_create(screen,", "));").replace("zink_bo_create", "bo_create")
    # The two places that round it.
    create = between(texts[BO], "   if (heap == ZINK_HEAP_DEVICE_LOCAL_VISIBLE) {\n", "   bool use_reusable_pool")
    internal = between(texts[BO], "   mai.allocationSize = size;\n", "   unsigned vk_heap_idx")
    limits = "screen->info.props.limits.minMemoryMapAlignment"
    condition = between(internal, "   if (screen->info", "{\n")
    internal = internal.replace(condition, "   if (true) ").replace("   mai.memoryTypeIndex = mem_type_idx;\n", "")
    code = """
#define MAX2(a, b) ((a) > (b) ? (a) : (b))
#define align(v, a) align64(v, a)
struct mai { const void *pNext; int memoryTypeIndex; uint64_t allocationSize; };
static uint64_t bo_create(void *screen, uint64_t size, unsigned alignment, int heap,
                          unsigned flags, int type, const void *next)
{
   struct mai mai = {0};
   (void)screen; (void)type; (void)next; (void)flags;
""" + create + internal + """
   (void)alignment;
   return mai.allocationSize;
}
static uint64_t allocation_size(struct winsys_handle *whandle, uint32_t width,
                                uint64_t required, bool is_buffer)
{
   struct { uint64_t size; } r = {required}, *reqs = &r;
   struct pipe_resource t = {width}, *templ = &t;
   struct { struct winsys_handle *whandle; } a = {whandle}, *alloc_info = &a;
   struct { bool is_buffer; } o = {is_buffer}, *obj = &o;
   struct mai mai = {whandle, 0, 0};
   int heap = ZINK_HEAP_DEVICE_LOCAL_VISIBLE;
   unsigned alignment = 256;
   void *screen = 0;
   (void)templ; (void)alloc_info; (void)obj;
""" + tail + "\n   return " + call + ");\n}\n"
    return PRELUDE + imports + code.replace(limits, "MAP_ALIGN") + MAIN


def run(patched):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "import.c"
        path.write_text(program(sources(patched)))
        binary = Path(directory) / "import"
        subprocess.run(["cc", "-std=gnu11", "-Wno-enum-conversion", str(path), "-o", str(binary)],
                       check=True)
        return subprocess.run([str(binary)], capture_output=True, text=True)


@unittest.skipUnless(SOURCE.is_dir(), "no guest Mesa source")
class ZinkImportSize(unittest.TestCase):
    def test_an_object_is_imported_with_its_own_size(self):
        result = run(patched=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_check_fails_on_unpatched_mesa(self):
        self.assertIn("64 * mib", run(patched=False).stderr)


if __name__ == "__main__":
    unittest.main()
