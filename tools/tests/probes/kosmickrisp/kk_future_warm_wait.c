/* SPDX-License-Identifier: MIT */
/* A brief wait must end at once for a compile that can't be ready in time.
 * Build with -I to the patched src/kosmickrisp/vulkan and src. */
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "kk_pipeline_future.h"

static unsigned open_gate, started;

static int32_t run(void *data)
{
   if (data)
      kk_future_mark_cold();
   __atomic_add_fetch(&started, 1, __ATOMIC_SEQ_CST);
   while (data && !__atomic_load_n(&open_gate, __ATOMIC_ACQUIRE))
      usleep(200);
   return 0;
}
static void destroy(void *data) { (void)data; }

static double wait_ms(struct kk_future *job, unsigned limit_ms, bool *ready)
{
   struct timespec deadline;
   clock_gettime(CLOCK_REALTIME, &deadline);
   deadline.tv_nsec += limit_ms * 1000000L;
   deadline.tv_sec += deadline.tv_nsec / 1000000000L;
   deadline.tv_nsec %= 1000000000L;
   int32_t result;
   uint64_t before = clock_gettime_nsec_np(CLOCK_MONOTONIC);
   *ready = kk_future_wait_warm(job, &deadline, &result);
   return (clock_gettime_nsec_np(CLOCK_MONOTONIC) - before) / 1e6;
}

int main(void)
{
   struct kk_future_pool pool;
   assert(kk_future_pool_init(&pool, 2));
   bool ready;
   struct kk_future *warm = kk_future_submit(&pool, NULL, false, NULL, run, destroy);
   double ms = wait_ms(warm, 400, &ready);
   printf("warm job: ready=%d %.2f ms\n", ready, ms);
   bool ok = ready;
   struct kk_future *cold[2], *queued;
   for (unsigned i = 0; i < 2; i++) {
      cold[i] = kk_future_submit(&pool, NULL, false, &pool, run, destroy);
      kk_future_prioritize(cold[i]);
   }
   while (__atomic_load_n(&started, __ATOMIC_ACQUIRE) < 3) usleep(100);
   ms = wait_ms(cold[0], 400, &ready);
   printf("running compile: ready=%d %.2f ms\n", ready, ms);
   ok &= !ready && ms < 100;
   queued = kk_future_submit(&pool, NULL, false, NULL, run, destroy);
   ms = wait_ms(queued, 400, &ready);
   printf("queued behind compiles: ready=%d %.2f ms\n", ready, ms);
   ok &= !ready && ms < 100;
   __atomic_store_n(&open_gate, 1, __ATOMIC_RELEASE);
   kk_future_wait(cold[0], false);
   ms = wait_ms(queued, 2000, &ready);
   printf("workers free again: ready=%d %.2f ms\n", ready, ms);
   ok &= ready;
   puts(ok ? "PASS" : "FAIL");
   return !ok;
}
