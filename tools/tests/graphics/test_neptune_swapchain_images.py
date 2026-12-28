"""Neptune's swapchain (0023) reports images that the host couldn't make."""
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
PATCH = ROOT / 'patches/neptune/0023-fail-swapchains-without-images.patch'
FIXTURE = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
typedef int32_t HRESULT;
#define NPT_S_OK 0
#define NPT_E_OUTOFMEMORY ((HRESULT)0x8007000e)
#define NPT_E_FAIL ((HRESULT)0x80004005)
#define NPT_FAILED(hr) ((hr) < 0)
#define NPT_SUCCEEDED(hr) ((hr) >= 0)
#define NPT_SC_PRESENT_IMAGES 3
struct npt_guest_swapchain_common {
   struct { uint32_t Width, Height, Format; } desc;
   void *present_tex[NPT_SC_PRESENT_IMAGES];
   uint64_t present_tex_id[NPT_SC_PRESENT_IMAGES];
   bool wsi_failed;
};
struct npt_guest_swapchain { struct npt_guest_swapchain_common base; void *device; HRESULT lost; };
static bool wsi = true;
static int made, refused = -1, released;
static HRESULT backbuffer;
static bool npt_gsc_wsi_backend_available(struct npt_guest_swapchain_common *c) { c->wsi_failed = !wsi; return wsi; }
static uint32_t gsc_pool_format(uint32_t format) { return format; }
static uint64_t npt_com_self_id(void *texture) { return (uintptr_t)texture; }
static void *npt_shared_texture_create_exportable(void *device, uint32_t w, uint32_t h, uint32_t format, int32_t *hr)
{
   (void)device; (void)w; (void)h; (void)format;
   *hr = made == refused ? NPT_E_FAIL : NPT_S_OK;
   return made == refused ? NULL : (void *)(uintptr_t)++made;
}
static void npt_gsc_release_pool(struct npt_guest_swapchain_common *c)
{
   released++;
   for (int i = 0; i < NPT_SC_PRESENT_IMAGES; i++)
      c->present_tex[i] = NULL;
}
static HRESULT gsc_create_backbuffer(struct npt_guest_swapchain *s) { (void)s; return backbuffer; }
@CODE@
int main(void)
{
   struct npt_guest_swapchain s = { .base.desc = { 1416, 796, 87 } };
   assert(gsc_create_images(&s) == NPT_S_OK && made == 3 && s.base.present_tex[2]);
   /* A resize the host refuses, for each image. */
   for (int i = 0; i < 3; i++) {
      made = 0, refused = i, released = 0;
      assert(gsc_create_images(&s) == NPT_E_FAIL && s.lost == NPT_E_FAIL && released == 1 && !s.base.present_tex[0]);
   }
   /* The next one works again. */
   made = 0, refused = -1;
   assert(gsc_create_images(&s) == NPT_S_OK && s.lost == NPT_S_OK);
   backbuffer = NPT_E_OUTOFMEMORY, made = 0;
   assert(gsc_create_images(&s) == NPT_E_OUTOFMEMORY && s.lost == NPT_E_OUTOFMEMORY && made == 0);
   /* Without a window system the game still runs. */
   backbuffer = NPT_S_OK, wsi = false;
   assert(gsc_create_images(&s) == NPT_S_OK && s.base.wsi_failed && made == 0);
   return 0;
}
'''


class NeptuneSwapchainImages(unittest.TestCase):
    def test_a_refused_image_fails_the_swapchain(self):
        lines = PATCH.read_text().split('diff --git a/src/virtio/neptune/npt_swapchain.c', 1)[1].splitlines()
        text = '\n'.join(line[1:] for line in lines if line[:1] in ('+', ' '))
        code = [re.search(rf'^static HRESULT\n{name}\(.*?^}}$', text, re.S | re.M)[0]
                for name in ('gsc_create_pool', 'gsc_create_images')]
        with tempfile.TemporaryDirectory() as directory:
            source, program = Path(directory) / 'images.c', Path(directory) / 'images'
            source.write_text(FIXTURE.replace('@CODE@', '\n'.join(code)))
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', str(source), '-o', str(program)], check=True)
            subprocess.run([str(program)], check=True)


if __name__ == '__main__':
    unittest.main()
