"""Compile the pinned renderer's real import/query functions with patch 0055.

No Vulkan device, VM, or cached source-tree mutation. BEFORE=1 is the negative
control: the identical unknown-resource assertions fail without the patch.
"""
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.tests.graphics.patched_sources import have_venus_host, venus_host_file


PRELUDE = r'''
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
enum { VIRGL_RESOURCE_FD_DMABUF, VIRGL_RESOURCE_FD_OPAQUE, VIRGL_RESOURCE_FD_SHM,
       VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR,
       VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT,
       VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT,
       VK_EXTERNAL_MEMORY_HANDLE_TYPE_HOST_ALLOCATION_BIT_EXT,
       VK_STRUCTURE_TYPE_MEMORY_HOST_POINTER_PROPERTIES_EXT,
       VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR,
       VK_STRUCTURE_TYPE_MEMORY_RESOURCE_ALLOCATION_SIZE_PROPERTIES_MESA,
       VK_SUCCESS=0, VK_ERROR_INVALID_EXTERNAL_HANDLE=-1 };
typedef int VkExternalMemoryHandleTypeFlagBits;
typedef struct { int sType; const void *pNext; int fd, handleType; } VkImportMemoryFdInfoKHR;
typedef struct { uint32_t resourceId; const void *pNext; } VkImportMemoryResourceInfoMESA;
typedef struct { int sType; void *pNext; uint32_t memoryTypeBits; } VkMemoryFdPropertiesKHR;
typedef struct { size_t allocationSize; } VkMemoryResourceAllocationSizePropertiesMESA;
typedef struct { int sType; uint32_t memoryTypeBits; } VkMemoryHostPointerPropertiesEXT;
struct vkr_resource { uint32_t res_id; int fd_type, shm_fd; union { int fd; } u; size_t size; };
struct vkr_shm { void *ptr; size_t size; };
struct vkr_context { bool fatal; struct vkr_resource *resource; };
struct vn_device_proc_table { int (*GetMemoryFdPropertiesKHR)(void *, int, int, VkMemoryFdPropertiesKHR *); };
struct vkr_physical_device { bool use_host_memory_import; size_t min_imported_host_pointer_alignment; };
struct vkr_device {
   struct vn_device_proc_table proc_table;
   struct vkr_physical_device *physical_device;
   struct { union { void *device; } handle; } base;
   int (*GetMemoryHostPointerPropertiesEXT)(void *, int, const void *, VkMemoryHostPointerPropertiesEXT *);
};
struct vn_dispatch_context { void *data; };
struct memory_props { void *pNext; uint32_t memoryTypeBits; };
struct vn_command_vkGetMemoryResourcePropertiesMESA {
   struct vkr_device *device; uint32_t resourceId; int ret;
   struct memory_props *pMemoryResourceProperties;
};
static struct vkr_resource *vkr_context_get_resource(struct vkr_context *ctx, uint32_t id)
{ return id == 1 ? ctx->resource : NULL; }
static void vkr_context_set_fatal(struct vkr_context *ctx) { ctx->fatal = true; }
#define vkr_log(...) ((void)0)
static int os_dupfd_cloexec(int fd) { return fd < 0 ? -1 : fd + 100; }
static struct vkr_device *vkr_device_from_handle(struct vkr_device *dev) { return dev; }
static void *vkr_find_struct(void *p, int type) { (void)type; return p; }
#define vn_replace_vkGetMemoryResourcePropertiesMESA_args_handle(args) ((void)args)
static struct vkr_shm shared;
static int imports, frees;
static struct vkr_shm *vkr_shm_import(int fd, size_t size, size_t alignment)
{
   (void)alignment;
   if (fd < 0)
      return NULL;
   imports++;
   shared = (struct vkr_shm){ .ptr = &shared, .size = size };
   return &shared;
}
static void vkr_shm_free(struct vkr_shm *shm) { assert(shm == &shared); frees++; }
static int pointer_props(void *dev, int type, const void *ptr, VkMemoryHostPointerPropertiesEXT *out)
{ (void)dev; assert(type == VK_EXTERNAL_MEMORY_HANDLE_TYPE_HOST_ALLOCATION_BIT_EXT && ptr == &shared);
  out->memoryTypeBits = 9; return VK_SUCCESS; }
static int queries;
static int props(void *dev, int type, int fd, VkMemoryFdPropertiesKHR *out)
{ (void)dev; (void)type; assert(fd == 42); queries++; out->memoryTypeBits = 7; return VK_SUCCESS; }
'''

MAIN = r'''
int main(void) {
   struct vkr_resource resource = { .fd_type=VIRGL_RESOURCE_FD_DMABUF, .u.fd=42, .size=4096 };
   struct vkr_context ctx = { .resource=&resource };
   VkImportMemoryResourceInfoMESA info = { .resourceId=99 };
   VkImportMemoryFdInfoKHR imported = { .fd=-1 };
   assert(!vkr_get_fd_info_from_resource_info(&ctx, &info, &imported));
   assert(!ctx.fatal && imported.fd == -1);
   struct vkr_physical_device physical = { .use_host_memory_import=true };
   struct vkr_device dev = { .proc_table.GetMemoryFdPropertiesKHR=props, .physical_device=&physical,
                             .GetMemoryHostPointerPropertiesEXT=pointer_props };
   VkMemoryResourceAllocationSizePropertiesMESA size = {0};
   struct memory_props out = { .pNext=&size };
   struct vn_dispatch_context dispatch = { .data=&ctx };
   struct vn_command_vkGetMemoryResourcePropertiesMESA args = {
      .device=&dev, .resourceId=99, .ret=VK_SUCCESS, .pMemoryResourceProperties=&out };
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_ERROR_INVALID_EXTERNAL_HANDLE && !ctx.fatal && queries == 0);
   info.resourceId = 1;
   assert(vkr_get_fd_info_from_resource_info(&ctx, &info, &imported));
   assert(imported.fd == 142 && imported.handleType == VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT);
   args.resourceId = 1;
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_SUCCESS && out.memoryTypeBits == 7 && size.allocationSize == 4096 && queries == 1);
   resource.fd_type = VIRGL_RESOURCE_FD_OPAQUE;
   assert(vkr_get_fd_info_from_resource_info(&ctx, &info, &imported));
   assert(imported.handleType == VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT);
   resource.u.fd = -1;
   assert(!vkr_get_fd_info_from_resource_info(&ctx, &info, &imported) && !ctx.fatal);
   /* Neither an opaque handle nor unusable shared memory ends the context. */
   args.ret = VK_SUCCESS;
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_ERROR_INVALID_EXTERNAL_HANDLE && !ctx.fatal && queries == 1);
   resource.fd_type = VIRGL_RESOURCE_FD_SHM;
   assert(!vkr_get_fd_info_from_resource_info(&ctx, &info, &imported) && !ctx.fatal);
   resource.shm_fd = -1;
   args.ret = VK_SUCCESS;
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_ERROR_INVALID_EXTERNAL_HANDLE && !ctx.fatal && !imports);
   resource.shm_fd = 5;
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_SUCCESS && out.memoryTypeBits == 9 && size.allocationSize == 4096);
   assert(imports == 1 && frees == 1);
   physical.use_host_memory_import = false;
   vkr_dispatch_vkGetMemoryResourcePropertiesMESA(&dispatch, &args);
   assert(args.ret == VK_ERROR_INVALID_EXTERNAL_HANDLE && !ctx.fatal && imports == 1);
   return 0;
}
'''


class InvalidImportTests(unittest.TestCase):
    @unittest.skipUnless(have_venus_host(), 'needs cc and the pinned virglrenderer checkout')
    def test_invalid_handles_fail_calls_without_poisoning_context(self):
        source = venus_host_file('src/venus/vkr_device_memory.c')
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            functions = []
            for name in ('vkr_get_fd_info_from_resource_info', 'vkr_dispatch_vkGetMemoryResourcePropertiesMESA'):
                match = re.search(r'static (?:bool|void)\n' + name + r'\(.*?\n\}', source, re.S)
                self.assertIsNotNone(match)
                functions.append(match.group())
            fixture = root / 'fixture.c'
            fixture.write_text(PRELUDE + '\n'.join(functions) + MAIN)
            executable = root / 'fixture'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-Wno-unused-function',
                            str(fixture), '-o', str(executable)], check=True, capture_output=True)
            subprocess.run([str(executable)], check=True, capture_output=True)


if __name__ == '__main__':
    unittest.main()
