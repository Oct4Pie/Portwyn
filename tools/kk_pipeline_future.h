/* SPDX-License-Identifier: MIT */
#ifndef PORTWYN_KK_PIPELINE_FUTURE_H
#define PORTWYN_KK_PIPELINE_FUTURE_H

#include <assert.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>
#include <stdio.h>
#ifdef __APPLE__
#include <os/lock.h>
#include <pthread/qos.h>
#include <unistd.h>
#endif

enum kk_future_state { KK_FUTURE_QUEUED, KK_FUTURE_RUNNING, KK_FUTURE_DONE };
struct kk_future;
struct kk_future_pool;
struct kk_future_worker_arg { struct kk_future_pool *pool; bool urgent_only; };
struct kk_future_pool {
   pthread_mutex_t mutex;
   pthread_cond_t work;
   pthread_cond_t urgent_work;
   pthread_cond_t changed;
   pthread_t workers[16];
   struct kk_future_worker_arg worker_args[16];
   unsigned worker_count;
   unsigned pending;
   int32_t first_error;
   bool stopping;
   struct kk_future *head, *tail;
   struct kk_future *buckets[256];
};
struct kk_future {
   struct kk_future_pool *pool;
   struct kk_future *queue_next, *hash_next;
   uint8_t key[32];
   bool keyed;
   bool compute;
   bool notify_waiters;
   unsigned refs;
   enum kk_future_state state;
   int32_t result;
   unsigned published;
   unsigned urgent;
#ifdef __APPLE__
   uint64_t callback_end_ns, publish_ns;
   pthread_t runner;
   pthread_override_t qos_override;
   os_unfair_lock priority_lock;
   int priority_fd;
   uint64_t priority_sequence;
   void (*priority_wakeup)(void *);
   void *priority_wakeup_data;
#endif
   void *data;
   int32_t (*run)(void *);
   void (*destroy)(void *);
};

static bool kk_compile_qos;
static pthread_once_t kk_compile_qos_once = PTHREAD_ONCE_INIT;

static void
kk_compile_qos_init(void)
{
   const char *value = getenv("PORTWYN_KK_COMPILE_QOS");
   kk_compile_qos = value && !strcmp(value, "1");
}

static bool
kk_compile_qos_enabled(void)
{
   pthread_once(&kk_compile_qos_once, kk_compile_qos_init);
   return kk_compile_qos;
}

#ifdef __APPLE__
static _Thread_local struct kk_future *kk_future_current;

/* The converter has its own pool lock. Never wait for it under the compile
 * queue lock. Detach takes the same job-local lock so the converter can't
 * recycle a descriptor or callback while a notification is in flight. */
static void
kk_future_notify_locked(struct kk_future *job)
{
   /* Urgency only rises once. Registration can see it before the promoter
    * gets this lock, so consume each registration exactly once. */
   if (job->priority_fd >= 0) {
      ssize_t sent;
      do { sent = write(job->priority_fd, &job->priority_sequence, sizeof(uint64_t)); }
      while (sent < 0 && errno == EINTR);
      if (sent != sizeof(uint64_t))
         fprintf(stderr, "PORTWYN_COMPILE_QOS:phase=notify-failed errno=%d\n", errno);
      job->priority_fd = -1;
   }
   if (job->priority_wakeup) {
      job->priority_wakeup(job->priority_wakeup_data);
      job->priority_wakeup = NULL;
   }
}

static inline bool
kk_future_attach_priority(int fd, uint64_t sequence)
{
   struct kk_future *job = kk_future_current;
   if (!job || !kk_compile_qos_enabled()) return false;
   os_unfair_lock_lock(&job->priority_lock);
   job->priority_fd = fd;
   job->priority_sequence = sequence;
   bool urgent = __atomic_load_n(&job->urgent, __ATOMIC_ACQUIRE);
   if (urgent) kk_future_notify_locked(job);
   os_unfair_lock_unlock(&job->priority_lock);
   return urgent;
}

static inline void
kk_future_detach_priority(void)
{
   struct kk_future *job = kk_future_current;
   if (!job) return;
   os_unfair_lock_lock(&job->priority_lock);
   job->priority_fd = -1;
   os_unfair_lock_unlock(&job->priority_lock);
}

static inline void
kk_future_set_priority_wakeup(void (*wakeup)(void *), void *data)
{
   struct kk_future *job = kk_future_current;
   if (!job || !kk_compile_qos_enabled()) return;
   os_unfair_lock_lock(&job->priority_lock);
   job->priority_wakeup = wakeup;
   job->priority_wakeup_data = data;
   if (wakeup && __atomic_load_n(&job->urgent, __ATOMIC_ACQUIRE))
      kk_future_notify_locked(job);
   os_unfair_lock_unlock(&job->priority_lock);
}

static void
kk_future_refresh_qos(void)
{
   if (kk_future_current && kk_compile_qos_enabled()) {
      unsigned urgent = __atomic_load_n(&kk_future_current->urgent, __ATOMIC_ACQUIRE);
      int result = pthread_set_qos_class_self_np(urgent ? QOS_CLASS_USER_INTERACTIVE :
                                                QOS_CLASS_BACKGROUND, 0);
      if (result) fprintf(stderr, "PORTWYN_COMPILE_QOS:phase=set-failed error=%d\n", result);
   }
}
#endif

static void
kk_future_unlink_queue(struct kk_future_pool *pool, struct kk_future *job)
{
   struct kk_future **link = &pool->head, *previous = NULL;
   while (*link && *link != job) {
      previous = *link;
      link = &(*link)->queue_next;
   }
   assert(*link == job);
   *link = job->queue_next;
   if (pool->tail == job)
      pool->tail = previous;
   job->queue_next = NULL;
}

static void
kk_future_unref(struct kk_future *job)
{
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   assert(job->refs);
   --job->refs;
   if (job->refs == 1 && job->state == KK_FUTURE_QUEUED) {
      kk_future_unlink_queue(pool, job);
      --job->refs;
      --pool->pending;
      if (!pool->pending)
         pthread_cond_broadcast(&pool->changed);
   }
   bool release = job->refs == 0;
   if (release && job->keyed) {
      struct kk_future **link = &pool->buckets[job->key[0]];
      while (*link != job) {
         assert(*link);
         link = &(*link)->hash_next;
      }
      *link = job->hash_next;
   }
   pthread_mutex_unlock(&pool->mutex);
   if (release) {
      job->destroy(job->data);
      free(job);
   }
}

static void
kk_future_ref(struct kk_future *job)
{
   pthread_mutex_lock(&job->pool->mutex);
   assert(job->refs);
   ++job->refs;
   pthread_mutex_unlock(&job->pool->mutex);
}

static void
kk_future_claim_locked(struct kk_future *job)
{
   /* A waiting draw must be able to promote the runner as soon as the
    * job leaves the queue, even before the runner starts QoS setup. */
   assert(job->state == KK_FUTURE_QUEUED);
   kk_future_unlink_queue(job->pool, job);
   job->state = KK_FUTURE_RUNNING;
#ifdef __APPLE__
   job->runner = pthread_self();
#endif
}

static int32_t
kk_future_execute(struct kk_future *job)
{
#ifdef __APPLE__
   struct kk_future *previous = kk_future_current;
   qos_class_t saved_qos;
   int saved_relative;
   pthread_get_qos_class_np(pthread_self(), &saved_qos, &saved_relative);
   kk_future_current = job;
   kk_future_refresh_qos();
#endif
   int32_t result = job->run(job->data);
#ifdef __APPLE__
   /* Same monotonic clock as Mesa's os_time_get_nano. Log only from
    * the waiting caller, never while holding the pool mutex. */
   job->callback_end_ns = clock_gettime_nsec_np(CLOCK_MONOTONIC);
   os_unfair_lock_lock(&job->priority_lock);
   job->priority_fd = -1;
   job->priority_wakeup = NULL;
   job->priority_wakeup_data = NULL;
   os_unfair_lock_unlock(&job->priority_lock);
#endif
   pthread_mutex_lock(&job->pool->mutex);
#ifdef __APPLE__
   pthread_override_t qos_override = job->qos_override;
   job->qos_override = NULL;
#endif
   job->result = result;
   job->state = KK_FUTURE_DONE;
   --job->pool->pending;
   if (result < 0 && !job->pool->first_error)
      job->pool->first_error = result;
#ifdef __APPLE__
   job->publish_ns = clock_gettime_nsec_np(CLOCK_MONOTONIC);
#endif
   __atomic_store_n(&job->published, 1, __ATOMIC_RELEASE);
   if (job->notify_waiters || !job->pool->pending)
      pthread_cond_broadcast(&job->pool->changed);
   pthread_mutex_unlock(&job->pool->mutex);
#ifdef __APPLE__
   /* Keep the worker promoted through publication. Dropping the override
    * must not delay the waiter or hold up other jobs under the pool lock. */
   if (qos_override)
      pthread_override_qos_class_end_np(qos_override);
   kk_future_current = previous;
   if (kk_compile_qos_enabled())
      pthread_set_qos_class_self_np(saved_qos == QOS_CLASS_UNSPECIFIED ?
                                  QOS_CLASS_DEFAULT : saved_qos, saved_relative);
#endif
   kk_future_unref(job);
   return result;
}

static void *
kk_future_worker(void *data)
{
   struct kk_future_worker_arg *arg = data;
   struct kk_future_pool *pool = arg->pool;
   pthread_cond_t *available = arg->urgent_only ? &pool->urgent_work : &pool->work;
   pthread_mutex_lock(&pool->mutex);
   for (;;) {
      while (!pool->stopping && (!pool->head ||
             (arg->urgent_only && !__atomic_load_n(&pool->head->urgent, __ATOMIC_ACQUIRE))))
         pthread_cond_wait(available, &pool->mutex);
      if (!pool->head && pool->stopping)
         break;
      struct kk_future *job = pool->head;
      kk_future_claim_locked(job);
      pthread_mutex_unlock(&pool->mutex);
      kk_future_execute(job);
      pthread_mutex_lock(&pool->mutex);
   }
   pthread_mutex_unlock(&pool->mutex);
   return NULL;
}

static void
kk_future_stop_workers(struct kk_future_pool *pool)
{
   pthread_mutex_lock(&pool->mutex);
   pool->stopping = true;
   pthread_cond_broadcast(&pool->work);
   pthread_cond_broadcast(&pool->urgent_work);
   pthread_mutex_unlock(&pool->mutex);
   for (unsigned i = 0; i < pool->worker_count; ++i)
      pthread_join(pool->workers[i], NULL);
}

static void
kk_future_destroy_pool_locks(struct kk_future_pool *pool)
{
   pthread_cond_destroy(&pool->urgent_work);
   pthread_cond_destroy(&pool->work);
   pthread_cond_destroy(&pool->changed);
   pthread_mutex_destroy(&pool->mutex);
}

static bool
kk_future_pool_init(struct kk_future_pool *pool, unsigned count)
{
   memset(pool, 0, sizeof(*pool));
   if (!count || count > 16 || pthread_mutex_init(&pool->mutex, NULL))
      return false;
   if (pthread_cond_init(&pool->changed, NULL)) {
      pthread_mutex_destroy(&pool->mutex);
      return false;
   }
   if (pthread_cond_init(&pool->work, NULL)) {
      pthread_cond_destroy(&pool->changed);
      pthread_mutex_destroy(&pool->mutex);
      return false;
   }
   if (pthread_cond_init(&pool->urgent_work, NULL)) {
      pthread_cond_destroy(&pool->work);
      pthread_cond_destroy(&pool->changed);
      pthread_mutex_destroy(&pool->mutex);
      return false;
   }
   for (; pool->worker_count < count; ++pool->worker_count) {
      struct kk_future_worker_arg *arg = &pool->worker_args[pool->worker_count];
      arg->pool = pool;
#ifdef __APPLE__
      /* Background variant rebuilds must not occupy every executor when a
       * draw needs a newly urgent job. A one-worker diagnostic stays serial. */
      arg->urgent_only = count > 1 && pool->worker_count == count - 1 && kk_compile_qos_enabled();
#endif
      if (pthread_create(&pool->workers[pool->worker_count], NULL,
                         kk_future_worker, arg)) {
         kk_future_stop_workers(pool);
         kk_future_destroy_pool_locks(pool);
         return false;
      }
   }
   return true;
}

static struct kk_future *
kk_future_submit(struct kk_future_pool *pool, const uint8_t *key, bool compute, void *data,
                  int32_t (*run)(void *), void (*destroy)(void *))
{
   struct kk_future *job = calloc(1, sizeof(*job));
   if (!job) {
      destroy(data);
      return NULL;
   }
   job->pool = pool;
   job->compute = compute;
#ifdef __APPLE__
   job->priority_lock = (os_unfair_lock)OS_UNFAIR_LOCK_INIT;
   job->priority_fd = -1;
#endif
   job->data = data;
   job->run = run;
   job->destroy = destroy;
   job->refs = 2;
   job->state = KK_FUTURE_QUEUED;
   pthread_mutex_lock(&pool->mutex);
   if (pool->stopping) {
      pthread_mutex_unlock(&pool->mutex);
      destroy(data);
      free(job);
      return NULL;
   }
   if (key) {
      for (struct kk_future *old = pool->buckets[key[0]]; old; old = old->hash_next) {
         if (!memcmp(old->key, key, 32)) {
            ++old->refs;
            pthread_mutex_unlock(&pool->mutex);
            destroy(data);
            free(job);
            return old;
         }
      }
      memcpy(job->key, key, 32);
      job->keyed = true;
      job->hash_next = pool->buckets[key[0]];
      pool->buckets[key[0]] = job;
   }
   if (compute && kk_compile_qos_enabled()) {
      /* Compute cannot skip first use. Keep urgent requests first, followed
       * by FIFO compute work, ahead of speculative graphics variants. */
      struct kk_future **link = &pool->head;
      while (*link && ((*link)->compute ||
             __atomic_load_n(&(*link)->urgent, __ATOMIC_ACQUIRE)))
         link = &(*link)->queue_next;
      job->queue_next = *link;
      *link = job;
   } else if (pool->tail)
      pool->tail->queue_next = job;
   else
      pool->head = job;
   if (!job->queue_next)
      pool->tail = job;
   ++pool->pending;
   /* A new job can run on any ordinary worker. A draw waiting on an
    * unrelated job or a worker reserved for urgent work can't use it. */
   pthread_cond_signal(&pool->work);
   pthread_mutex_unlock(&pool->mutex);
   return job;
}

static bool
kk_future_ready_result(struct kk_future *job, int32_t *result)
{
   if (!__atomic_load_n(&job->published, __ATOMIC_ACQUIRE))
      return false;
   *result = job->result;
   return true;
}

static bool kk_future_prioritize_locked(struct kk_future *job);

static void
kk_future_notify_converter(struct kk_future *job)
{
#ifdef __APPLE__
   os_unfair_lock_lock(&job->priority_lock);
   kk_future_notify_locked(job);
   os_unfair_lock_unlock(&job->priority_lock);
#else
   (void)job;
#endif
}

static int32_t
kk_future_wait(struct kk_future *job, bool promote)
{
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   if (promote && job->state == KK_FUTURE_QUEUED) {
      /* The waiting caller will do the work. Don't wake a reserved
       * worker to race the caller for the same job. */
      __atomic_store_n(&job->urgent, 1, __ATOMIC_RELEASE);
      kk_future_claim_locked(job);
      pthread_mutex_unlock(&pool->mutex);
      return kk_future_execute(job);
   }
   if (kk_future_prioritize_locked(job)) {
      pthread_mutex_unlock(&pool->mutex);
      kk_future_notify_converter(job);
      pthread_mutex_lock(&pool->mutex);
   }
   while (job->state != KK_FUTURE_DONE) {
      job->notify_waiters = true;
      pthread_cond_wait(&pool->changed, &pool->mutex);
   }
   int32_t result = job->result;
   pthread_mutex_unlock(&pool->mutex);
   return result;
}

/* Urgent jobs stay on the worker pool. Never execute a queued compile on a
 * bounded-wait caller: doing so would turn its time limit into an unbounded
 * compiler call. The legacy inline-promotion option remains separate. */
static bool
kk_future_prioritize_locked(struct kk_future *job)
{
   if (job->state == KK_FUTURE_DONE)
      return false;
   struct kk_future_pool *pool = job->pool;
   bool first = !__atomic_exchange_n(&job->urgent, 1, __ATOMIC_ACQ_REL);
#ifdef __APPLE__
   if (first && job->state == KK_FUTURE_RUNNING && kk_compile_qos_enabled()) {
      if (!job->qos_override)
         job->qos_override = pthread_override_qos_class_start_np(
            job->runner, QOS_CLASS_USER_INTERACTIVE, 0);
      return true;
   }
#else
   (void)first;
#endif
   if (job->state == KK_FUTURE_QUEUED && pool->head != job) {
      kk_future_unlink_queue(pool, job);
      job->queue_next = pool->head;
      pool->head = job;
      if (!pool->tail)
         pool->tail = job;
   }
   if (job->state == KK_FUTURE_QUEUED)
      pthread_cond_signal(&pool->urgent_work);
   return false;
}

static void
kk_future_prioritize(struct kk_future *job)
{
   pthread_mutex_lock(&job->pool->mutex);
   bool notify = kk_future_prioritize_locked(job);
   pthread_mutex_unlock(&job->pool->mutex);
   if (notify) kk_future_notify_converter(job);
}

/* Absolute CLOCK_REALTIME deadline, shared across all stages in one draw.
 * published result is checked even at timeout, including failed compiles. */
static bool
kk_future_wait_until(struct kk_future *job, const struct timespec *deadline,
                     int32_t *result)
{
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   while (job->state != KK_FUTURE_DONE) {
      job->notify_waiters = true;
      int status = pthread_cond_timedwait(&pool->changed, &pool->mutex, deadline);
      if (status == ETIMEDOUT)
         break;
      assert(status == 0);
   }
   bool ready = job->state == KK_FUTURE_DONE;
   if (ready)
      *result = job->result;
   pthread_mutex_unlock(&pool->mutex);
   return ready;
}

static int32_t
kk_future_pool_drain(struct kk_future_pool *pool)
{
   pthread_mutex_lock(&pool->mutex);
   while (pool->pending)
      pthread_cond_wait(&pool->changed, &pool->mutex);
   int32_t result = pool->first_error;
   pthread_mutex_unlock(&pool->mutex);
   return result;
}

static void
kk_future_pool_finish(struct kk_future_pool *pool)
{
   kk_future_stop_workers(pool);
   assert(!pool->head);
   for (unsigned i = 0; i < 256; ++i)
      assert(!pool->buckets[i]);
   kk_future_destroy_pool_locks(pool);
}
#endif
