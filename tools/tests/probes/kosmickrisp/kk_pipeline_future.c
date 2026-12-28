/* SPDX-License-Identifier: MIT */
#ifdef __APPLE__
#include <pthread.h>
#include <pthread/qos.h>
static int checked_end_override(pthread_override_t);
static int checked_get_qos(pthread_t, qos_class_t *, int *);
#define pthread_override_qos_class_end_np checked_end_override
#define pthread_get_qos_class_np checked_get_qos
#endif
#include "../../../kk_pipeline_future.h"
#ifdef __APPLE__
#undef pthread_override_qos_class_end_np
#undef pthread_get_qos_class_np
#endif
#include <stdatomic.h>
#include <stdio.h>
#include <time.h>
#include <spawn.h>
#include <sys/wait.h>

extern char **environ;

struct gate {
   pthread_mutex_t mutex;
   pthread_cond_t changed;
   unsigned entered;
   bool open;
};
struct payload {
   struct gate *gate;
   atomic_int *runs, *frees;
   int32_t result;
};

static void gate_init(struct gate *g)
{
   memset(g, 0, sizeof(*g));
   assert(!pthread_mutex_init(&g->mutex, NULL));
   assert(!pthread_cond_init(&g->changed, NULL));
}
#define gate_wait_entered(g, count) gate_wait_entered_at(g, count, #g, __LINE__)
static void gate_wait_entered_at(struct gate *g, unsigned count, const char *name, int line)
{
   struct timespec deadline;
   assert(!clock_gettime(CLOCK_REALTIME, &deadline));
   deadline.tv_sec += 10;
   pthread_mutex_lock(&g->mutex);
   while (g->entered < count) {
      if (pthread_cond_timedwait(&g->changed, &g->mutex, &deadline)) {
         fprintf(stderr, "line %d: %s has %u of %u after 10 s\n", line, name, g->entered, count);
         abort();
      }
   }
   pthread_mutex_unlock(&g->mutex);
}
static void gate_open(struct gate *g)
{
   pthread_mutex_lock(&g->mutex);
   g->open = true;
   pthread_cond_broadcast(&g->changed);
   pthread_mutex_unlock(&g->mutex);
}
static void gate_finish(struct gate *g)
{
   pthread_cond_destroy(&g->changed);
   pthread_mutex_destroy(&g->mutex);
}
static void gate_enter(struct gate *g)
{
   pthread_mutex_lock(&g->mutex);
   ++g->entered;
   pthread_cond_broadcast(&g->changed);
   while (!g->open)
      pthread_cond_wait(&g->changed, &g->mutex);
   pthread_mutex_unlock(&g->mutex);
}
static int32_t run(void *ptr)
{
   struct payload *p = ptr;
   atomic_fetch_add(p->runs, 1);
   if (p->gate)
      gate_enter(p->gate);
   return p->result;
}
static void destroy(void *ptr)
{
   struct payload *p = ptr;
   atomic_fetch_add(p->frees, 1);
   free(p);
}
static struct kk_future *submit(struct kk_future_pool *pool, const uint8_t *key,
                                struct gate *gate, atomic_int *runs,
                                atomic_int *frees, int32_t result)
{
   struct payload *p = malloc(sizeof(*p));
   assert(p);
   *p = (struct payload){gate, runs, frees, result};
   struct kk_future *job = kk_future_submit(pool, key, false, p, run, destroy);
   assert(job);
   return job;
}

#ifdef __APPLE__
static struct gate *ending, *starting;

static int checked_get_qos(pthread_t thread, qos_class_t *qos, int *relative)
{
   if (starting)
      gate_enter(starting);
   return pthread_get_qos_class_np(thread, qos, relative);
}

static void check_promotion_at_claim(void)
{
   struct kk_future_pool pool;
   struct gate claimed;
   atomic_int runs = 0, frees = 0;
   gate_init(&claimed);
   starting = &claimed;
   assert(kk_future_pool_init(&pool, 1));
   struct kk_future *job = submit(&pool, NULL, NULL, &runs, &frees, 7);
   /* A draw can need a job after dequeue but before QoS setup starts. */
   gate_wait_entered(&claimed, 1);
   kk_future_prioritize(job);
   assert(job->state == KK_FUTURE_RUNNING && !atomic_load(&runs));
   assert(job->qos_override && pthread_equal(job->runner, pool.workers[0]));
   gate_open(&claimed);
   assert(kk_future_wait(job, true) == 7);
   kk_future_unref(job);
   kk_future_pool_finish(&pool);
   starting = NULL;
   gate_finish(&claimed);
   assert(atomic_load(&runs) == 1 && atomic_load(&frees) == 1);
   puts("priority reaches claimed worker before callback setup: pass");
}

static int checked_end_override(pthread_override_t token)
{
   if (ending)
      gate_enter(ending);
   return pthread_override_qos_class_end_np(token);
}

struct notification {
   struct gate installed, waking;
};

static void wake_converter(void *ptr)
{
   gate_enter(ptr);
}

static int32_t wait_for_converter(void *ptr)
{
   struct notification *n = ptr;
   kk_future_set_priority_wakeup(wake_converter, &n->waking);
   gate_enter(&n->installed);
   kk_future_set_priority_wakeup(NULL, NULL);
   return 9;
}

static void no_destroy(void *ptr) { (void)ptr; }

static void *promote_converter(void *ptr)
{
   kk_future_prioritize(ptr);
   return NULL;
}

static void check_independent_publication(void)
{
   struct kk_future_pool pool;
   struct notification n;
   struct gate compile;
   atomic_int runs = 0, frees = 0;
   gate_init(&n.installed);
   gate_init(&n.waking);
   gate_init(&compile);
   assert(kk_future_pool_init(&pool, 3));
   struct kk_future *first = kk_future_submit(&pool, NULL, false, &n,
                                               wait_for_converter, no_destroy);
   assert(first);
   gate_wait_entered(&n.installed, 1);
   struct kk_future *second = submit(&pool, NULL, &compile, &runs, &frees, 7);
   gate_wait_entered(&compile, 1);
   pthread_t promoter;
   assert(!pthread_create(&promoter, NULL, promote_converter, first));
   gate_wait_entered(&n.waking, 1);
   /* While the converter lock is unavailable, a different pipeline must
    * still be able to publish its result and return it to a draw. */
   gate_open(&compile);
   uint64_t deadline = clock_gettime_nsec_np(CLOCK_MONOTONIC) + 10000000000ull;
   int32_t result;
   while (!kk_future_ready_result(second, &result)) {
      assert(clock_gettime_nsec_np(CLOCK_MONOTONIC) < deadline);
      nanosleep(&(struct timespec){ .tv_nsec = 1000000 }, NULL);
   }
   assert(result == 7);
   assert(kk_future_wait(second, false) == 7);
   kk_future_unref(second);
   gate_open(&n.waking);
   assert(!pthread_join(promoter, NULL));
   gate_open(&n.installed);
   assert(kk_future_wait(first, false) == 9);
   kk_future_unref(first);
   kk_future_pool_finish(&pool);
   assert(n.waking.entered == 1 && atomic_load(&runs) == 1 && atomic_load(&frees) == 1);
   gate_finish(&compile);
   gate_finish(&n.waking);
   gate_finish(&n.installed);
   puts("unrelated pipeline publishes during converter promotion: pass");
}

static void check_late_notification(void)
{
   int fds[2];
   assert(!pipe(fds));
   struct gate waking;
   gate_init(&waking);
   gate_open(&waking);
   struct kk_future job = { .priority_lock = OS_UNFAIR_LOCK_INIT, .priority_fd = -1 };
   kk_future_current = &job;
   kk_future_set_priority_wakeup(wake_converter, &waking);
   assert(!kk_future_attach_priority(fds[1], 10));
   kk_future_detach_priority();
   kk_future_set_priority_wakeup(NULL, NULL);
   /* Model a promoter that has raised urgency but hasn't taken the job
    * lock yet. A replacement registration must see exactly one wake. */
   __atomic_store_n(&job.urgent, 1, __ATOMIC_RELEASE);
   assert(kk_future_attach_priority(fds[1], 11));
   kk_future_set_priority_wakeup(wake_converter, &waking);
   kk_future_notify_converter(&job);
   kk_future_detach_priority();
   kk_future_set_priority_wakeup(NULL, NULL);
   assert(kk_future_attach_priority(fds[1], 12));
   kk_future_detach_priority();
   kk_future_current = NULL;
   close(fds[1]);
   uint64_t seq;
   assert(read(fds[0], &seq, sizeof(seq)) == sizeof(seq) && seq == 11);
   assert(read(fds[0], &seq, sizeof(seq)) == sizeof(seq) && seq == 12);
   assert(read(fds[0], &seq, sizeof(seq)) == 0);
   close(fds[0]);
   assert(waking.entered == 1);
   gate_finish(&waking);
   puts("late promotion leaves one wake per registration: pass");
}

static void check_publish_before_demotion(void)
{
   struct kk_future_pool pool;
   struct gate compile, demote;
   atomic_int runs = 0, frees = 0;
   gate_init(&compile);
   gate_init(&demote);
   ending = &demote;
   assert(kk_future_pool_init(&pool, 1));
   struct kk_future *job = submit(&pool, NULL, &compile, &runs, &frees, -13);
   gate_wait_entered(&compile, 1);
   kk_future_prioritize(job);
   assert(job->qos_override);
   gate_open(&compile);
   gate_wait_entered(&demote, 1);
   /* Hold the worker inside override teardown. A draw must already be
    * able to read the result and acquire the pool lock. */
   int32_t result;
   assert(kk_future_ready_result(job, &result) && result == -13);
   assert(job->callback_end_ns && job->publish_ns >= job->callback_end_ns);
   assert(!pthread_mutex_trylock(&pool.mutex));
   pthread_mutex_unlock(&pool.mutex);
   assert(kk_future_wait(job, false) == -13);
   kk_future_unref(job);
   assert(kk_future_pool_drain(&pool) == -13);
   gate_open(&demote);
   kk_future_pool_finish(&pool);
   ending = NULL;
   assert(atomic_load(&frees) == 1);
   gate_finish(&compile);
   gate_finish(&demote);
   puts("result published and pool unlocked before QoS demotion: pass");
}
#endif

static void *deadline_wait(void *ptr)
{
   struct timespec deadline;
   assert(!clock_gettime(CLOCK_REALTIME, &deadline));
   deadline.tv_sec += 5;
   int32_t result;
   assert(kk_future_wait_until(ptr, &deadline, &result) && result == -13);
   struct timespec end;
   assert(!clock_gettime(CLOCK_REALTIME, &end));
   assert(end.tv_sec < deadline.tv_sec);
   return NULL;
}

static void check_wait_while_busy(void)
{
   struct kk_future_pool pool;
   struct gate busy, compile;
   atomic_int runs = 0, frees = 0;
   gate_init(&busy);
   gate_init(&compile);
   assert(kk_future_pool_init(&pool, 2));
   struct kk_future *other = submit(&pool, NULL, &busy, &runs, &frees, 0);
   struct kk_future *job = submit(&pool, NULL, &compile, &runs, &frees, -13);
   gate_wait_entered(&busy, 1);
   gate_wait_entered(&compile, 1);
   pthread_t waiter;
   assert(!pthread_create(&waiter, NULL, deadline_wait, job));
   /* Reacquiring the mutex after registration guarantees the timed wait
    * started before completion. The pool cannot drain during this wait. */
   for (unsigned i = 0; ; ++i) {
      pthread_mutex_lock(&pool.mutex);
      bool registered = job->notify_waiters;
      pthread_mutex_unlock(&pool.mutex);
      if (registered) break;
      assert(i < 2000);
      struct timespec tick = {0, 1000000};
      nanosleep(&tick, NULL);
   }
   gate_open(&compile);
   assert(!pthread_join(waiter, NULL));
   kk_future_unref(job);
   gate_open(&busy);
   assert(kk_future_wait(other, false) == 0);
   kk_future_unref(other);
   assert(kk_future_pool_drain(&pool) == -13);
   kk_future_pool_finish(&pool);
   gate_finish(&busy);
   gate_finish(&compile);
   assert(atomic_load(&frees) == 2);
   puts("timed waiter notified with another job pending: pass");
}

static void check_parallel_and_orphaned_running(void)
{
   struct kk_future_pool pool;
   struct gate gate;
   atomic_int runs = 0, frees = 0;
   assert(kk_future_pool_init(&pool, 6));
   gate_init(&gate);
   struct kk_future *jobs[6];
   for (unsigned i = 0; i < 6; ++i)
      jobs[i] = submit(&pool, NULL, &gate, &runs, &frees, 0);
   gate_wait_entered(&gate, 6);
   for (unsigned i = 0; i < 6; ++i)
      kk_future_unref(jobs[i]);
   assert(atomic_load(&frees) == 0);
   gate_open(&gate);
   assert(kk_future_pool_drain(&pool) == 0);
   kk_future_pool_finish(&pool);
   assert(atomic_load(&runs) == 6 && atomic_load(&frees) == 6);
   gate_finish(&gate);
}

static void check_cancel_promote_dedupe_failure(void)
{
   struct kk_future_pool pool;
   struct gate gate;
   atomic_int runs = 0, frees = 0;
   uint8_t key[32] = {1}, other_key[32] = {1, 2};
   assert(kk_future_pool_init(&pool, 1));
   gate_init(&gate);
   struct kk_future *blocker = submit(&pool, NULL, &gate, &runs, &frees, 0);
   gate_wait_entered(&gate, 1);
   struct kk_future *cancelled = submit(&pool, other_key, NULL, &runs, &frees, 4);
   kk_future_unref(cancelled);
   assert(atomic_load(&runs) == 1 && atomic_load(&frees) == 1);
   struct kk_future *a = submit(&pool, key, NULL, &runs, &frees, -13);
   struct kk_future *b = submit(&pool, key, NULL, &runs, &frees, 0);
   assert(a == b && atomic_load(&frees) == 2);
   kk_future_ref(a);
   assert(kk_future_wait(a, true) == -13);
   int32_t ready;
   assert(kk_future_ready_result(a, &ready) && ready == -13);
   assert(kk_future_wait(b, false) == -13);
   assert(atomic_load(&runs) == 2);
   struct kk_future *c = submit(&pool, key, NULL, &runs, &frees, 0);
   assert(c == a && kk_future_wait(c, false) == -13);
   kk_future_unref(c);
   kk_future_unref(a);
   kk_future_unref(b);
   assert(atomic_load(&frees) == 3);
   kk_future_unref(a);
   assert(atomic_load(&frees) == 4);
   gate_open(&gate);
   assert(kk_future_wait(blocker, false) == 0);
   kk_future_unref(blocker);
   assert(kk_future_pool_drain(&pool) == -13);
   kk_future_pool_finish(&pool);
   assert(atomic_load(&frees) == 5);
   gate_finish(&gate);
}

static void check_urgent_queue_and_bounded_wait(void)
{
   struct kk_future_pool pool;
   struct gate blocker_gate, urgent_gate;
   atomic_int runs = 0, frees = 0;
   assert(kk_future_pool_init(&pool, 1));
   gate_init(&blocker_gate);
   gate_init(&urgent_gate);
   struct kk_future *blocker = submit(&pool, NULL, &blocker_gate, &runs, &frees, 0);
   gate_wait_entered(&blocker_gate, 1);
   struct kk_future *background = submit(&pool, NULL, NULL, &runs, &frees, 0);
   struct kk_future *urgent = submit(&pool, NULL, &urgent_gate, &runs, &frees, -13);
   kk_future_prioritize(urgent);
   struct timespec deadline;
   assert(!clock_gettime(CLOCK_REALTIME, &deadline));
   int32_t result = 123;
   assert(!kk_future_wait_until(urgent, &deadline, &result));
   assert(result == 123 && atomic_load(&runs) == 1);
   gate_open(&blocker_gate);
   gate_wait_entered(&urgent_gate, 1);
   /* The later urgent request was taken before the older background job. */
   assert(atomic_load(&runs) == 2);
   gate_open(&urgent_gate);
   assert(kk_future_wait(urgent, false) == -13);
   assert(kk_future_wait_until(urgent, &deadline, &result) && result == -13);
   kk_future_unref(urgent);
   assert(kk_future_wait(background, false) == 0);
   kk_future_unref(background);
   assert(kk_future_wait(blocker, false) == 0);
   kk_future_unref(blocker);
   assert(kk_future_pool_drain(&pool) == -13);
   kk_future_pool_finish(&pool);
   assert(atomic_load(&frees) == 3);
   gate_finish(&blocker_gate);
   gate_finish(&urgent_gate);
}

struct ordered_payload {
   unsigned id, *order;
   atomic_uint *cursor;
};

static int32_t ordered_run(void *ptr)
{
   struct ordered_payload *p = ptr;
   p->order[atomic_fetch_add(p->cursor, 1)] = p->id;
   return 0;
}

static void check_compute_queue(bool qos)
{
   assert(!setenv("PORTWYN_KK_COMPILE_QOS", qos ? "1" : "0", 1));
   struct kk_future_pool pool;
   struct gate gate;
   atomic_int runs = 0, frees = 0;
   atomic_uint cursor = 0;
   unsigned order[5] = {0};
   assert(kk_future_pool_init(&pool, 1));
   gate_init(&gate);
   struct kk_future *blocker = submit(&pool, NULL, &gate, &runs, &frees, 0);
   gate_wait_entered(&gate, 1);
   struct kk_future *jobs[6];
   for (unsigned i = 0; i < 6; ++i) {
      struct ordered_payload *data = malloc(sizeof(*data));
      assert(data);
      *data = (struct ordered_payload){i, order, &cursor};
      jobs[i] = kk_future_submit(&pool, NULL, i == 2 || i == 3 || i == 5,
                                 data, ordered_run, free);
      assert(jobs[i]);
   }
   kk_future_unref(jobs[5]); // queued compute cancellation must unlink normally
   kk_future_prioritize(jobs[4]); // urgent graphics still wins over compute
   gate_open(&gate);
   assert(kk_future_pool_drain(&pool) == 0);
   const unsigned expected_on[] = {4, 2, 3, 0, 1};
   const unsigned expected_off[] = {4, 0, 1, 2, 3};
   assert(atomic_load(&cursor) == 5);
   assert(!memcmp(order, qos ? expected_on : expected_off, sizeof(order)));
   for (unsigned i = 0; i < 5; ++i)
      kk_future_unref(jobs[i]);
   kk_future_unref(blocker);
   kk_future_pool_finish(&pool);
   gate_finish(&gate);
   assert(atomic_load(&runs) == 1 && atomic_load(&frees) == 1);
   printf("compute queue: qos=%u urgent-first=pass compute-fifo=pass cancel=pass\n", qos);
   assert(!unsetenv("PORTWYN_KK_COMPILE_QOS"));
}

int main(int argc, char **argv)
{
   if (argc == 2 && strcmp(argv[1], "general")) {
      assert(!strcmp(argv[1], "qos-on") || !strcmp(argv[1], "qos-off"));
      check_compute_queue(!strcmp(argv[1], "qos-on"));
      return 0;
   }
   if (argc == 1) {
#ifdef __APPLE__
      /* With one background executor blocked, urgent work uses the reserved
       * executor rather than waiting for a background compile to finish. */
      assert(!setenv("PORTWYN_KK_COMPILE_QOS", "1", 1));
      check_promotion_at_claim();
      check_publish_before_demotion();
      check_independent_publication();
      check_late_notification();
      {
         struct kk_future_pool burst_pool;
         struct gate burst_gate;
         atomic_int burst_runs = 0, burst_frees = 0;
         struct kk_future *jobs[503];
         gate_init(&burst_gate);
         assert(kk_future_pool_init(&burst_pool, 4));
         for (unsigned i = 0; i < 3; ++i)
            jobs[i] = submit(&burst_pool, NULL, &burst_gate, &burst_runs, &burst_frees, 0);
         gate_wait_entered(&burst_gate, 3);
         for (unsigned i = 3; i < 503; ++i)
            jobs[i] = submit(&burst_pool, NULL, NULL, &burst_runs, &burst_frees, 0);
         pthread_mutex_lock(&burst_pool.mutex);
         unsigned pending = burst_pool.pending;
         pthread_mutex_unlock(&burst_pool.mutex);
         assert(pending == 503 && atomic_load(&burst_runs) == 3);
         struct timespec start, finish;
         clock_gettime(CLOCK_MONOTONIC, &start);
         assert(kk_future_wait(jobs[502], false) == 0);
         clock_gettime(CLOCK_MONOTONIC, &finish);
         assert(atomic_load(&burst_runs) == 4); // none of the 499 older jobs won
         long long urgent_ns = (finish.tv_sec - start.tv_sec) * 1000000000ll
                             + finish.tv_nsec - start.tv_nsec;
         printf("pipeline burst: background_pending=%u urgent_wait_ns=%lld older_background_started=0\n",
                pending, urgent_ns);
         gate_open(&burst_gate);
         for (unsigned i = 0; i < 503; ++i) {
            assert(kk_future_wait(jobs[i], false) == 0);
            kk_future_unref(jobs[i]);
         }
         kk_future_pool_finish(&burst_pool);
         gate_finish(&burst_gate);
         assert(atomic_load(&burst_frees) == 503);
      }
      struct kk_future_pool priority_pool;
      struct gate background_gate;
      atomic_int priority_runs = 0, priority_frees = 0;
      gate_init(&background_gate);
      assert(kk_future_pool_init(&priority_pool, 2));
      struct kk_future *background = submit(&priority_pool, NULL, &background_gate,
         &priority_runs, &priority_frees, 0);
      gate_wait_entered(&background_gate, 1);
      struct kk_future *urgent = submit(&priority_pool, NULL, NULL,
         &priority_runs, &priority_frees, 0);
      assert(kk_future_wait(urgent, false) == 0);
      assert(atomic_load(&priority_runs) == 2);
      gate_open(&background_gate);
      assert(kk_future_wait(background, false) == 0);
      kk_future_unref(urgent); kk_future_unref(background);
      kk_future_pool_finish(&priority_pool);
      gate_finish(&background_gate);
      assert(!unsetenv("PORTWYN_KK_COMPILE_QOS"));
#endif
      /* Options are fixed at first use. Exercise each policy in a fresh process. */
      for (unsigned i = 0; i < 2; ++i) {
         char *child_argv[] = {argv[0], i ? "qos-on" : "qos-off", NULL};
         pid_t child;
         assert(!posix_spawn(&child, argv[0], NULL, NULL, child_argv, environ));
         int status;
         assert(waitpid(child, &status, 0) == child);
         assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
      }
      char *general_argv[] = {argv[0], "general", NULL};
      pid_t general;
      assert(!posix_spawn(&general, argv[0], NULL, NULL, general_argv, environ));
      int status;
      assert(waitpid(general, &status, 0) == general);
      assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
      return 0;
   }
   assert(!setenv("PORTWYN_KK_COMPILE_QOS", "0", 1));
   check_wait_while_busy();
   check_urgent_queue_and_bounded_wait();
   for (unsigned i = 0; i < 50; ++i) {
      check_parallel_and_orphaned_running();
      check_cancel_promote_dedupe_failure();
   }
   puts("pipeline future controls: parallel, destroy, cancel, promote, dedupe, failure: pass");
   return 0;
}
