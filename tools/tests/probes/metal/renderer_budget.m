/* Compile with the pinned renderer's accounting code. */
#include "portwyn_metal_budget.m"
#undef NDEBUG
#include <assert.h>

#define MIB (UINT64_C(1) << 20)

int main(int argc, char **argv)
{
   assert(argc == 2);
   @autoreleasepool {
      if (!strcmp(argv[1], "limits")) {
         assert(budget_limit(8192*MIB, 5461*MIB) == 2048*MIB);
         assert(budget_limit(8192*MIB, 1536*MIB) == (1536*MIB / 100)*95);
         assert(budget_limit(16384*MIB, 10922*MIB) == (10922*MIB / 100)*95);
         assert(budget_limit(65536*MIB, 65536*MIB) == 49152*MIB);
         assert(budget_limit(8192*MIB, 0) == 0);
         assert(!portwyn_metal_reserve(UINT64_MAX));
         assert(portwyn_metal_reserve(1024*MIB));
         portwyn_metal_finish(1024*MIB, false);
         assert(portwyn_metal_reserve(1024*MIB));
         portwyn_metal_finish(1024*MIB, true);
         assert(!portwyn_metal_reserve(1024*MIB + 1));
         assert(!portwyn_metal_reserve(768*MIB + 1));
         assert(portwyn_metal_reserve(768*MIB));
         portwyn_metal_finish(768*MIB, false);
         assert(portwyn_desktop("portwyn-lane=kosmickrisp:labwc"));
         assert(portwyn_desktop("Xwayland"));
         assert(!portwyn_desktop("notlabwc"));
         assert(!portwyn_desktop(NULL));
         assert(!portwyn_metal_reserve_for(1024*MIB + 1, true));
         assert(portwyn_metal_reserve_for(1024*MIB, true));
         portwyn_metal_finish(1024*MIB, false);
         portwyn_metal_release(1024*MIB);
         assert(portwyn_metal_reserve(1600*MIB));
         portwyn_metal_finish(1600*MIB, false);
      } else if (!strcmp(argv[1], "hold")) {
         assert(portwyn_metal_reserve(1152*MIB));
         puts("reserved");
         fflush(stdout);
         (void)getchar();
      } else if (!strcmp(argv[1], "other")) {
         assert(!portwyn_metal_reserve(1024*MIB));
         assert(portwyn_metal_reserve(128*MIB));
         portwyn_metal_finish(128*MIB, false);
      } else if (!strcmp(argv[1], "alone")) {
         assert(portwyn_metal_reserve(1024*MIB));
         portwyn_metal_finish(1024*MIB, false);
      } else if (!strcmp(argv[1], "busy")) {
         /* Another process holds the lock for as long as this runs. */
         assert(portwyn_metal_reserve(64*MIB));
         /* The fastest of 20 rounds: a busy Mac delays some, a wait for the lock delays all. */
         uint64_t fastest = UINT64_MAX;
         for (unsigned round = 0; round < 20; round++) {
            const uint64_t start = clock_gettime_nsec_np(CLOCK_MONOTONIC);
            for (unsigned i = 0; i < 10; i++) {
               assert(portwyn_metal_reserve(1*MIB));
               portwyn_metal_finish(1*MIB, false);
            }
            const uint64_t taken = clock_gettime_nsec_np(CLOCK_MONOTONIC) - start;
            if (taken < fastest) fastest = taken;
         }
         assert(fastest < 10 * 1000 * 1000);
         assert(!portwyn_metal_reserve(UINT64_C(1) << 40));
      } else if (!strcmp(argv[1], "deny")) {
         assert(!portwyn_metal_reserve(1));
      } else if (!strcmp(argv[1], "metal")) {
         portwyn_metal_sample();
         uint64_t before = device.currentAllocatedSize;
         id<MTLBuffer> buffer = [device newBufferWithLength:16*MIB options:MTLResourceStorageModeShared];
         assert(buffer && device.currentAllocatedSize > before);
         portwyn_metal_release(0);
         uint64_t row;
         assert(pread(fd, &row, 8, slot*8) == 8);
         assert(row >= before + 16*MIB);
         assert(!portwyn_metal_reserve_for(2048*MIB - before, true));
         [buffer release];
      } else {
         return 1;
      }
   }
   return 0;
}
