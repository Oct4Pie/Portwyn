/* What a host library must do before a player sees a frame: draw into an image
 * whose memory another process can map. The colour changes every run, so no
 * shader cache can hide a compiler that doesn't start. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

#define WIDTH 256u
#define HEIGHT 128u

#define NEED(ok, ...) \
   do { \
      if (!(ok)) { \
         printf("PROBE failed: " __VA_ARGS__); \
         printf("\n"); \
         exit(1); \
      } \
   } while (0)

/* Another mapping of the image's memory, as the VMM makes one. */
static inline void
check_shared_image(int fd, size_t offset, size_t stride, uint32_t left, uint32_t right)
{
   const size_t size = offset + stride * HEIGHT;
   const uint8_t *map = (const uint8_t *)mmap(NULL, size, PROT_READ, MAP_SHARED, fd, 0);
   NEED(map != MAP_FAILED, "the image's memory can't be shared");
   for (uint32_t y = 0; y < HEIGHT; y++) {
      const uint32_t *row = (const uint32_t *)(map + offset + y * stride);
      for (uint32_t x = 0; x < WIDTH; x++) {
         const uint32_t want = x < WIDTH / 2 ? left : right;
         NEED(row[x] == want, "pixel %u,%u is %08x, not %08x", x, y, row[x], want);
      }
   }
   printf("PROBE drawn and shared %ux%u left=%08x right=%08x\n", WIDTH, HEIGHT, left, right);
}
