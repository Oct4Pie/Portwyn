"""Run zink's fence wait with timeouts that end after the clock."""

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
FINISHED_ORDER = ROOT / "patches/mesa/0048-zink-finished-batch-order.patch"
ENDLESS_WAIT = ROOT / "patches/mesa/0053-zink-endless-fence-wait.patch"
FENCE = "src/gallium/drivers/zink/zink_fence.c"
TIME = "src/util/os_time.c"

PRELUDE = r"""
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#define OS_TIMEOUT_INFINITE 0xffffffffffffffffull
#define PIPE_FLUSH_ASYNC 1
#define util_add_overflow(type, a, b, c) __builtin_add_overflow(a, b, c)
#define p_atomic_set(p, v) (*(p) = (v))
#define mtx_lock(m) ((void)(m))
#define mtx_unlock(m) ((void)(m))
struct pipe_context { void (*flush)(struct pipe_context *, void *, unsigned); };
/* ready_at is when the other thread or the GPU gets there. */
struct util_queue_fence { int64_t ready_at; };
struct zink_fence { uint64_t batch_id; bool submitted, completed; };
struct zink_batch_state {
   struct zink_fence fence;
   struct { int mtx; uint32_t usage, submit_count; } usage;
   struct util_queue_fence flush_completed;
   bool has_work;
};
struct zink_context { struct pipe_context base; struct zink_batch_state *bs; struct zink_fence *deferred_fence; };
struct zink_tc_fence {
   struct util_queue_fence ready;
   void *tc_token;
   struct pipe_context *deferred_ctx;
   struct zink_fence *fence;
   uint32_t submit_count;
};
struct zink_screen { bool device_lost, threaded_submit; int64_t gpu_done; };
static int64_t now = 1000000000;
static struct zink_context context;
static struct zink_batch_state state;
static int64_t os_time_get_nano(void) { return now; }
static bool wait_until(int64_t ready, int64_t end)
{
   if (ready > end) { if (end > now) now = end; return false; }
   if (ready > now) now = ready;
   return true;
}
static bool util_queue_fence_is_signalled(struct util_queue_fence *f) { return f->ready_at <= now; }
static void util_queue_fence_wait(struct util_queue_fence *f) { wait_until(f->ready_at, INT64_MAX); }
static bool util_queue_fence_wait_timeout(struct util_queue_fence *f, int64_t end)
{ return wait_until(f->ready_at, end == (int64_t)OS_TIMEOUT_INFINITE ? INT64_MAX : end); }
static void threaded_context_flush(struct pipe_context *p, void *t, bool async) { (void)p; (void)t; (void)async; }
static struct pipe_context *threaded_context_unwrap_sync(struct pipe_context *p) { return p; }
static struct zink_context *zink_context(struct pipe_context *p) { return (struct zink_context *)p; }
static struct zink_batch_state *zink_batch_state(struct zink_fence *f)
{ (void)f; state.fence.submitted |= state.flush_completed.ready_at <= now; return &state; }
static bool zink_screen_timeline_wait(struct zink_screen *s, uint64_t id, uint64_t timeout)
{
   int64_t end;
   (void)id;
   if (timeout > INT64_MAX || __builtin_add_overflow(now, (int64_t)timeout, &end)) end = INT64_MAX;
   return wait_until(s->gpu_done, end);
}
"""

MAIN = r"""
enum { MS = 1000000 };
/* The flush leaves the app's queue after `flush` ms, the driver's after `submit`, the GPU ends at `done`. */
static bool finish(uint64_t timeout, int flush, int submit, int done)
{
   struct zink_screen screen = {.threaded_submit = submit > 0, .gpu_done = now + (int64_t)done * MS};
   struct zink_tc_fence fence = {.ready = {now + (int64_t)flush * MS}, .tc_token = &fence, .fence = &state.fence};
   state = (struct zink_batch_state){.flush_completed = {now + (int64_t)submit * MS}};
   state.fence.batch_id = 7;
   state.fence.submitted = submit == 0;
   state.usage.submit_count = submit == 0;
   struct zink_context *ctx = &context;
   ctx->bs = &state;
   return zink_fence_finish(&screen, &ctx->base, &fence, timeout);
}
#define CHECK(expected, ...) do { if (finish(__VA_ARGS__) != (expected)) { printf("%s\n", #__VA_ARGS__); failed = 1; } } while (0)
int main(void)
{
   int failed = 0;
   CHECK(true, INT64_MAX, 5, 0, 9);
   CHECK(true, INT64_MAX, 0, 0, 9);
   CHECK(true, INT64_MAX - 1000, 5, 0, 9);
   CHECK(true, (uint64_t)INT64_MAX + 1, 5, 0, 9);
   CHECK(true, UINT64_MAX, 5, 0, 9);
   CHECK(true, UINT64_MAX, 0, 0, 9);
   /* Limited waits keep their end. */
   CHECK(true, 10 * MS, 5, 0, 9);
   CHECK(false, 8 * MS, 5, 0, 9);
   CHECK(false, 4 * MS, 5, 0, 9);
   CHECK(false, 0, 5, 0, 9);
   CHECK(false, 0, 0, 0, 9);
   CHECK(true, 0, 0, 0, 0);
   return failed;
}
"""


def between(text, start, end):
    first = text.index(start)
    return text[first:text.index(end, first) + len(end)]


def run(*patches):
    with tempfile.TemporaryDirectory() as directory:
        folder = Path(directory)
        for path in (FENCE, TIME):
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / path).write_bytes(subprocess.check_output(["git", "-C", str(SOURCE), "show", "HEAD:" + path]))
        for patch in patches:
            subprocess.run(["git", "apply", "--include=" + FENCE, str(patch)], cwd=folder, check=True)
        fence = (folder / FENCE).read_text()
        start = "static uint64_t\nremaining_timeout(" if "\nremaining_timeout(" in fence else "static bool\ntc_fence_finish("
        body = between(fence, start, "\nstatic bool\nfence_finish(").removesuffix("static bool\nfence_finish(")
        time = "static int64_t\n" + between((folder / TIME).read_text(), "os_time_get_absolute_timeout(", "\n}\n")
        (folder / "fence.c").write_text(PRELUDE + time + body + MAIN)
        subprocess.run(["cc", "-std=gnu11", "-Wall", "-Werror", "fence.c", "-o", "fence"], cwd=folder, check=True)
        return subprocess.run([str(folder / "fence")], capture_output=True, text=True)


@unittest.skipUnless(SOURCE.is_dir(), "no guest Mesa source")
class ZinkFenceWait(unittest.TestCase):
    def test_an_end_after_the_clock_waits_for_the_batch(self):
        result = run(FINISHED_ORDER, ENDLESS_WAIT)
        self.assertEqual((result.returncode, result.stdout), (0, ""), result.stderr)

    def test_the_check_fails_without_the_fix(self):
        lines = run(FINISHED_ORDER).stdout.splitlines()
        self.assertEqual(lines, ["INT64_MAX, 5, 0, 9", "INT64_MAX, 0, 0, 9", "INT64_MAX - 1000, 5, 0, 9",
                                 "(uint64_t)INT64_MAX + 1, 5, 0, 9"])


if __name__ == "__main__":
    unittest.main()
