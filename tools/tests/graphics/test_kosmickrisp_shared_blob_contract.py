from __future__ import annotations

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()


from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]


class KosmicKrispSharedBlobContractTests(unittest.TestCase):
    def test_linear_modifier_queries_preserve_flags2_and_capacity(self) -> None:
        compiler = shutil.which("cc")
        if not compiler:
            self.skipTest("C compiler unavailable")
        patch = (ROOT / "patches/virglrenderer/0012-honest-linear-capabilities.patch").read_text()
        helper_hunk = patch.split("vkr_physical_device_emulate_drm_props(void *chain", 1)[1].split("@@", 1)[0]
        helper = "static void\nvkr_physical_device_emulate_drm_props(void *chain" + helper_hunk.split("\n", 1)[0] + "\n{\n"
        helper += "\n".join(line[1:] for line in helper_hunk.splitlines()[1:] if line.startswith("+")) + "\n}\n"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "test.c").write_text('''
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
typedef uint64_t VkFormatFeatureFlags2;
typedef uint32_t VkFormatFeatureFlags;
#define DRM_FORMAT_MOD_LINEAR 0
#define VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT 1
#define VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_2_EXT 2
typedef struct { uint64_t drmFormatModifier; uint32_t drmFormatModifierPlaneCount;
   uint32_t drmFormatModifierTilingFeatures; } VkDrmFormatModifierPropertiesEXT;
typedef struct { uint64_t drmFormatModifier; uint32_t drmFormatModifierPlaneCount;
   uint64_t drmFormatModifierTilingFeatures; } VkDrmFormatModifierProperties2EXT;
typedef struct { uint32_t sType; void *pNext; uint32_t drmFormatModifierCount;
   VkDrmFormatModifierPropertiesEXT *pDrmFormatModifierProperties;
} VkDrmFormatModifierPropertiesListEXT;
typedef struct { uint32_t sType; void *pNext; uint32_t drmFormatModifierCount;
   VkDrmFormatModifierProperties2EXT *pDrmFormatModifierProperties;
} VkDrmFormatModifierPropertiesList2EXT;
struct chain { uint32_t sType; void *pNext; };
static void *vkr_find_struct(void *p, uint32_t type) {
   for (struct chain *c = p; c; c = c->pNext) if (c->sType == type) return c;
   return NULL;
}
''' + helper + '''
int main(void) {
   VkDrmFormatModifierPropertiesEXT out = {9, 9, 9};
   VkDrmFormatModifierProperties2EXT out2 = {9, 9, 9};
   VkDrmFormatModifierPropertiesList2EXT list2 = {2, NULL, 0, &out2};
   VkDrmFormatModifierPropertiesListEXT list = {1, &list2, 0, &out};
   uint64_t features = (UINT64_C(1) << 40) | 3;
   vkr_physical_device_emulate_drm_props(&list, features);
   assert(out.drmFormatModifierTilingFeatures == 9);
   assert(out2.drmFormatModifierTilingFeatures == 9);
   assert(!list.drmFormatModifierCount && !list2.drmFormatModifierCount);
   list.drmFormatModifierCount = list2.drmFormatModifierCount = 2;
   vkr_physical_device_emulate_drm_props(&list, features);
   assert(list.drmFormatModifierCount == 1 && list2.drmFormatModifierCount == 1);
   assert(out.drmFormatModifier == 0 && out2.drmFormatModifier == 0);
   assert(out.drmFormatModifierTilingFeatures == 3);
   assert(out2.drmFormatModifierTilingFeatures == features);
   list.pDrmFormatModifierProperties = NULL;
   list2.pDrmFormatModifierProperties = NULL;
   list.drmFormatModifierCount = list2.drmFormatModifierCount = 0;
   vkr_physical_device_emulate_drm_props(&list, 0);
   assert(list.drmFormatModifierCount == 1 && list2.drmFormatModifierCount == 1);
   return 0;
}
''')
            subprocess.run([compiler, "-Wall", "-Wextra", "-Werror", str(root / "test.c"),
                            "-o", str(root / "test")], check=True, capture_output=True, text=True)
            subprocess.run([str(root / "test")], check=True, capture_output=True)

    def test_host_backing_alignment_overflow_and_export_lifetime(self) -> None:
        compiler = shutil.which("cc")
        if not compiler:
            self.skipTest("C compiler unavailable")
        patch = (ROOT / "patches/virglrenderer/0010-host-memory-import.patch").read_text()
        header = patch.split("+++ b/src/venus/vkr_host_memory.h\n", 1)[1].split("diff --git", 1)[0]
        header = "\n".join(line[1:] for line in header.splitlines() if line.startswith("+"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "util").mkdir()
            (root / "vkr_host_memory.h").write_text(header)
            (root / "util/anon_file.h").write_text('''
#include <fcntl.h>
static int os_create_anonymous_file(size_t size, const char *name) {
   (void)name;
   char path[] = "/tmp/portwyn-shm-test-XXXXXX";
   int fd = mkstemp(path);
   if (fd < 0) return -1;
   unlink(path);
   if (ftruncate(fd, size)) { close(fd); return -1; }
   return fd;
}
''')
            (root / "test.c").write_text('''
#include <assert.h>
#include <string.h>
#define MAX2(a,b) ((a) > (b) ? (a) : (b))
#include "vkr_host_memory.h"
int main(void) {
   assert(!vkr_shm_alloc(0, 4096));
   assert(!vkr_shm_alloc(UINT64_MAX, 4096));
   assert(!vkr_shm_alloc(INT64_MAX, 4096));
   assert(!vkr_shm_alloc(1, UINT64_C(1) << 63));
   assert(!vkr_shm_alloc(1, 65537));
   const size_t alignments[] = {4096, 16384, 65536, 1048576};
   for (unsigned i = 0; i < 4; i++) {
      struct vkr_shm *shm = vkr_shm_alloc(17001, alignments[i]);
      assert(shm);
      size_t alignment = MAX2((size_t)getpagesize(), alignments[i]);
      assert(!((uintptr_t)shm->ptr % alignment));
      assert(!(shm->size % alignment));
      assert(shm->size >= 17001);
      memset(shm->ptr, 0x5a, shm->size);
      int exported = dup(shm->fd);
      assert(exported >= 0);
      size_t size = shm->size;
      vkr_shm_free(shm);
      void *map = mmap(NULL, size, PROT_READ, MAP_SHARED, exported, 0);
      assert(map != MAP_FAILED);
      assert(((unsigned char *)map)[0] == 0x5a);
      assert(((unsigned char *)map)[size-1] == 0x5a);
      munmap(map, size);
      close(exported);
   }
   return 0;
}
''')
            subprocess.run([compiler, "-Wall", "-Wextra", "-Werror", "-I", str(root),
                            str(root / "test.c"), "-o", str(root / "test")], check=True,
                           capture_output=True, text=True)
            subprocess.run([str(root / "test")], check=True, capture_output=True)

if __name__ == "__main__":
    unittest.main()
