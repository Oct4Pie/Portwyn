/* Native process-boundary regression. The runner stops/kills only this test's
 * identity-verified context workers; there is no VM or writable guest disk. */
#include "virglrenderer.h"
#include <stdbool.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <time.h>

static _Atomic uint64_t retired[4];

static void fence(void *cookie, uint32_t id) { (void)cookie; (void)id; }
static void context_fence(void *cookie, uint32_t ctx, uint32_t ring, uint64_t id)
{
    (void)cookie;
    if (ctx < 4 && ring == 0) atomic_store(&retired[ctx], id);
}

static int expect_fence(uint32_t ctx, uint64_t id) {
    if (virgl_renderer_context_create_fence(ctx, 0, 0, id)) return 1;
    for (int i = 0; i < 1000; i++) {
        if (atomic_load(&retired[ctx]) == id) return 0;
        const struct timespec delay = { .tv_nsec = 1000000 };
        nanosleep(&delay, NULL);
    }
    return 2;
}

static int create_context(uint32_t id, const char *name, uint32_t name_len) {
    return virgl_renderer_context_create_with_flags(id, 4 /* Venus */, name_len, name);
}

int main(void) {
    int cookie;
    struct virgl_renderer_callbacks callbacks = {
        .version = 4, .write_fence = fence, .write_context_fence = context_fence };
    const int flags = VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_RENDER_SERVER |
        VIRGL_RENDERER_THREAD_SYNC | VIRGL_RENDERER_ASYNC_FENCE_CB |
        VIRGL_RENDERER_VENUS;
    const char doomed[] = "portwyn-worker-doomed";
    const char survivor[] = "portwyn-worker-survivor";
    const char stalled[] = "portwyn-worker-stalled";
    const char restarted[] = "portwyn-worker-after-destroy";
    const char replacement[] = "portwyn-worker-after-failure";

    if (virgl_renderer_init(&cookie, flags, &callbacks)) return 2;
    if (create_context(1, doomed, sizeof(doomed) - 1)) return 3;
    if (create_context(2, survivor, sizeof(survivor) - 1)) return 4;
    if (!virgl_renderer_is_render_server_alive()) return 5;
    if (!virgl_renderer_is_context_alive(1) || !virgl_renderer_is_context_alive(2)) return 14;
    if (expect_fence(2, 201)) return 25;

    if (create_context(3, stalled, sizeof(stalled) - 1)) return 18;
    puts("ALIVE_READY");
    fflush(stdout);
    if (getchar() == EOF) return 19;
    /* SIGSTOP leaves the socket alive but the worker unable to progress. The
     * destroy operation must terminate it without waiting for it to respond.
     * This is a native lifetime control, not simulated Vulkan device loss. */
    if (!virgl_renderer_is_context_alive(3)) return 20;
    /* A CPU timeline fence needs no VkDevice, but this stopped worker cannot
     * retire it. Destroy must join the async proxy thread without that reply. */
    if (virgl_renderer_context_create_fence(3, 0, 0, 301)) return 26;
    if (atomic_load(&retired[3]) != 0) return 27;
    fprintf(stderr, "worker-test: alive destroy dispatch context=3\n");
    virgl_renderer_context_destroy(3);
    /* A callback during teardown is permitted; after join its old lifetime
     * cannot deliver another callback into the reused context. */
    fprintf(stderr, "worker-test: alive destroy joined context=3 retired=%llu\n",
            (unsigned long long)atomic_load(&retired[3]));
    if (virgl_renderer_is_context_alive(3) || !virgl_renderer_is_context_alive(2)) return 21;
    if (create_context(3, restarted, sizeof(restarted) - 1)) return 22;
    if (!virgl_renderer_is_context_alive(3)) return 23;
    if (expect_fence(3, 302) || expect_fence(2, 202)) return 29;
    puts("ALIVE_DESTROYED");
    fflush(stdout);
    if (getchar() == EOF) return 24;
    virgl_renderer_context_destroy(3);

    puts("READY");
    fflush(stdout);
    if (getchar() == EOF) return 6;

    if (!virgl_renderer_is_render_server_alive()) return 7;
    if (virgl_renderer_is_context_alive(1) || !virgl_renderer_is_context_alive(2)) return 15;

    /* The dead context must fail through its own command path instead of
     * poisoning the render-server control connection. */
    uint32_t command = 0;
    if (virgl_renderer_submit_cmd(&command, 1, 1) == 0) return 8;
    if (!virgl_renderer_is_render_server_alive()) return 9;

    /* Destroy the exited lifetime and reuse its numeric ID, while the
     * pre-existing survivor worker remains owned by the same server. */
    fprintf(stderr, "worker-test: exited destroy dispatch context=1\n");
    virgl_renderer_context_destroy(1);
    fprintf(stderr, "worker-test: exited destroy joined context=1\n");
    if (create_context(1, replacement, sizeof(replacement) - 1)) return 10;
    if (!virgl_renderer_is_context_alive(1)) return 16;
    if (expect_fence(1, 101) || expect_fence(2, 203)) return 30;
    puts("ISOLATED");
    fflush(stdout);
    if (getchar() == EOF) return 11;

    virgl_renderer_context_destroy(1);
    virgl_renderer_context_destroy(2);
    if (virgl_renderer_is_context_alive(2) || !virgl_renderer_is_render_server_alive()) return 17;
    virgl_renderer_cleanup(&cookie);
    puts("DONE");
    return 0;
}
