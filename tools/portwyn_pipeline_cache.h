/* SPDX-License-Identifier: MIT
 * Portwyn host cache storage. Included after vkr_device/physical_device.h.
 * A driver cache hit can still require Metal work; this is persistence, not
 * compilation telemetry. No guest paths or guest-supplied file names are used.
 */
#ifndef PORTWYN_PIPELINE_CACHE_H
#define PORTWYN_PIPELINE_CACHE_H
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdio.h>
#pragma push_macro("LIST_ENTRY")
#undef LIST_ENTRY
#include <sys/file.h>
#pragma pop_macro("LIST_ENTRY")
#include <sys/stat.h>
#include <sys/mman.h>
#include <sys/statvfs.h>
#include <stdatomic.h>
#include <time.h>
#include <unistd.h>

/* Opaque driver blobs cannot be pruned by entry. Do not turn a fixed blob
 * size into a permanent persistence cliff. Preserve free disk space instead;
 * failed exports keep dirty state and the previous valid generation.
 */
#define PORTWYN_PIPELINE_CACHE_DISK_RESERVE (1024ull * 1024ull * 1024ull)
#define PORTWYN_PIPELINE_CACHE_CHECKPOINT_NS (15ull * 1000 * 1000 * 1000)
/* Each store rewrites the whole file. Wait longer when little is new. */
#define PORTWYN_PIPELINE_CACHE_CHECKPOINT_PIPELINES 64
#define PORTWYN_PIPELINE_CACHE_SMALL_CHECKPOINT_NS (120ull * 1000 * 1000 * 1000)

struct portwyn_cache_worker {
   pthread_mutex_t mutex;
   pthread_t thread;
   bool joinable;
   atomic_bool running;
   struct vkr_device *device;
   VkPipelineCache snapshot;
   unsigned dirty;
};

static inline uint64_t
portwyn_cache_clock(void)
{
   struct timespec now;
   if (clock_gettime(CLOCK_MONOTONIC, &now))
      return 0;
   return (uint64_t)now.tv_sec * 1000000000ull + now.tv_nsec;
}

/* Caller holds the cache write lock. Final/device-cache destruction still
 * forces a store, regardless of this periodic-checkpoint policy.
 */
static inline bool
portwyn_cache_checkpoint_due(struct vkr_device *dev)
{
   uint64_t now = portwyn_cache_clock();
   uint64_t wait = atomic_load_explicit(&dev->portwyn_cache_dirty, memory_order_relaxed) >=
                         PORTWYN_PIPELINE_CACHE_CHECKPOINT_PIPELINES
                      ? PORTWYN_PIPELINE_CACHE_CHECKPOINT_NS
                      : PORTWYN_PIPELINE_CACHE_SMALL_CHECKPOINT_NS;
   return now && now >= dev->portwyn_cache_checkpoint_ns &&
          now - dev->portwyn_cache_checkpoint_ns >= wait;
}

static inline void
portwyn_cache_mkdirs(char *path)
{
   for (char *p = path + 1; *p; p++) {
      if (*p == '/') {
         *p = 0;
         mkdir(path, 0700);
         *p = '/';
      }
   }
   mkdir(path, 0700);
}

static inline void *
portwyn_cache_read(struct vkr_device *dev, size_t *size)
{
   *size = 0;
   int fd = open(dev->portwyn_cache_path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
   if (fd < 0)
      return NULL;
   struct stat st;
   void *data = NULL;
   if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size < 32 ||
       (uintmax_t)st.st_size > SIZE_MAX)
      goto out;
   data = mmap(NULL, (size_t)st.st_size, PROT_READ, MAP_PRIVATE, fd, 0);
   if (data == MAP_FAILED) {
      data = NULL;
      goto out;
   }
   /* Reject incompatible/truncated headers before passing opaque data to a
    * driver. Its remaining payload validation is still the driver's job.
    */
   uint32_t header[4];
   memcpy(header, data, sizeof(header));
   const VkPhysicalDeviceProperties *p = &dev->physical_device->properties;
   if (header[0] < 32 || header[0] > (size_t)st.st_size ||
       header[1] != VK_PIPELINE_CACHE_HEADER_VERSION_ONE ||
       header[2] != p->vendorID || header[3] != p->deviceID ||
       memcmp((char *)data + 16, p->pipelineCacheUUID, VK_UUID_SIZE)) {
      vkr_log("PORTWYN_PIPELINE_CACHE:incompatible-or-invalid-header:path=%s", dev->portwyn_cache_path);
      munmap(data, (size_t)st.st_size);
      data = NULL;
      goto out;
   }
   *size = (size_t)st.st_size;
out:
   close(fd);
   return data;
}

static inline void
portwyn_cache_init(struct vkr_device *dev)
{
   pthread_rwlock_init(&dev->portwyn_cache_lock, NULL);
   atomic_init(&dev->portwyn_cache_dirty, 0);
   dev->portwyn_cache_checkpoint_ns = portwyn_cache_clock();
   dev->portwyn_cache_worker = calloc(1, sizeof(*dev->portwyn_cache_worker));
   if (dev->portwyn_cache_worker) {
      atomic_init(&dev->portwyn_cache_worker->running, false);
      if (pthread_mutex_init(&dev->portwyn_cache_worker->mutex, NULL)) {
         free(dev->portwyn_cache_worker);
         dev->portwyn_cache_worker = NULL;
      }
   }
   const char *root = getenv("PORTWYN_VKR_CACHE_DIR");
   char directory[PATH_MAX];
   if (root && !strcmp(root, "0")) {
      vkr_log("PORTWYN_PIPELINE_CACHE:disabled:explicit-policy");
      return;
   }
   if (!root) {
      const char *home = getenv("HOME");
      if (!home || home[0] != '/')
         return;
      if (snprintf(directory, sizeof(directory), "%s/Library/Caches/Portwyn/Shaders/v1", home) >= (int)sizeof(directory))
         return;
   } else if (root[0] != '/' || snprintf(directory, sizeof(directory), "%s", root) >= (int)sizeof(directory)) {
      vkr_log("PORTWYN_PIPELINE_CACHE:disabled:invalid-directory");
      return;
   }
   portwyn_cache_mkdirs(directory);
   VkPhysicalDeviceDriverProperties driver = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
   };
   VkPhysicalDeviceProperties2 props = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
      .pNext = &driver,
   };
   dev->physical_device->proc_table.GetPhysicalDeviceProperties2(
      dev->physical_device->base.handle.physical_device, &props);
   /* Stable slot per driver/device, with UUID validation inside the file.
    * Upgrading the bundle replaces an incompatible generation instead of
    * leaving an unbounded directory for each build or worker process.
    */
   if (snprintf(dev->portwyn_cache_path, sizeof(dev->portwyn_cache_path),
                "%s/driver-%u-%08x-%08x.bin", directory, driver.driverID,
                props.properties.vendorID, props.properties.deviceID) >= (int)sizeof(dev->portwyn_cache_path)) {
      dev->portwyn_cache_path[0] = 0;
      return;
   }
   size_t size;
   void *data = portwyn_cache_read(dev, &size);
   VkPipelineCacheCreateInfo info = {
      .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
      .initialDataSize = size,
      .pInitialData = data,
   };
   uint64_t start = portwyn_cache_clock();
   VkResult result = dev->proc_table.CreatePipelineCache(dev->base.handle.device,
      &info, NULL, &dev->portwyn_cache);
   uint64_t end = portwyn_cache_clock();
   VkResult initial_result = result;
   if (data)
      munmap(data, size);
   if (result != VK_SUCCESS && size) {
      vkr_log("PORTWYN_PIPELINE_CACHE:driver-rejected-generation:bytes=%zu:result=%d", size, result);
      info.initialDataSize = 0;
      info.pInitialData = NULL;
      dev->portwyn_cache = VK_NULL_HANDLE;
      result = dev->proc_table.CreatePipelineCache(dev->base.handle.device,
                                                  &info, NULL, &dev->portwyn_cache);
   }
   vkr_log("PORTWYN_PIPELINE_CACHE:load:driver=%s:bytes=%zu:result=%d:worker=%u:"
           "initial_result=%d:initial_ns=%llu:path=%s",
           driver.driverName, size, result, (unsigned)getpid(), initial_result,
           (unsigned long long)(start && end >= start ? end - start : 0), dev->portwyn_cache_path);
   if (result != VK_SUCCESS)
      dev->portwyn_cache = VK_NULL_HANDLE;
}

/* Caller holds the device's exclusive cache lock. Disk lock protects the
 * read/merge/atomic-replace transaction across isolated renderer workers.
 */
static inline void
portwyn_cache_store(struct vkr_device *dev)
{
   if (!dev->portwyn_cache || !dev->portwyn_cache_dirty)
      return;
   dev->portwyn_cache_checkpoint_ns = portwyn_cache_clock();
   char lock_path[PATH_MAX], temporary[PATH_MAX];
   if (snprintf(lock_path, sizeof(lock_path), "%s.lock", dev->portwyn_cache_path) >= (int)sizeof(lock_path) ||
       snprintf(temporary, sizeof(temporary), "%s.tmp", dev->portwyn_cache_path) >= (int)sizeof(temporary))
      return;
   int lock = open(lock_path, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
   if (lock < 0)
      return;
   if (flock(lock, LOCK_EX)) {
      close(lock);
      return;
   }
   size_t prior_size;
   void *prior_data = portwyn_cache_read(dev, &prior_size);
   if (prior_data) {
      VkPipelineCache previous = VK_NULL_HANDLE;
      VkPipelineCacheCreateInfo info = {
         .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
         .initialDataSize = prior_size, .pInitialData = prior_data,
      };
      if (dev->proc_table.CreatePipelineCache(dev->base.handle.device, &info, NULL, &previous) == VK_SUCCESS) {
         dev->proc_table.MergePipelineCaches(dev->base.handle.device, dev->portwyn_cache, 1, &previous);
         dev->proc_table.DestroyPipelineCache(dev->base.handle.device, previous, NULL);
      }
      munmap(prior_data, prior_size);
   }
   size_t size = 0;
   VkResult result = dev->proc_table.GetPipelineCacheData(dev->base.handle.device, dev->portwyn_cache, &size, NULL);
   struct statvfs space;
   bool room = !fstatvfs(lock, &space) &&
      (long double)space.f_bavail * space.f_frsize >=
         (long double)size + PORTWYN_PIPELINE_CACHE_DISK_RESERVE;
   if (result != VK_SUCCESS || size < 32 || !room) {
      vkr_log("PORTWYN_PIPELINE_CACHE:store-skipped:bytes=%zu:disk-space=%d:result=%d", size, room, result);
      close(lock);
      return;
   }
   void *data = malloc(size);
   if (!data) {
      close(lock);
      return;
   }
   result = dev->proc_table.GetPipelineCacheData(dev->base.handle.device, dev->portwyn_cache, &size, data);
   /* The lock makes the name ours; a killed worker's file is reused. */
   int fd = result == VK_SUCCESS
               ? open(temporary, O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW | O_CLOEXEC, 0600)
               : -1;
   bool saved = false;
   if (fd >= 0) {
      size_t done = 0;
      while (done < size) {
         ssize_t n = write(fd, (char *)data + done, size - done);
         if (n < 0 && errno == EINTR)
            continue;
         if (n <= 0)
            break;
         done += n;
      }
      saved = done == size && !fsync(fd);
      close(fd);
      saved = saved && !rename(temporary, dev->portwyn_cache_path);
      if (!saved)
         unlink(temporary);
   }
   free(data);
   vkr_log("PORTWYN_PIPELINE_CACHE:store:bytes=%zu:saved=%d:path=%s", size, saved, dev->portwyn_cache_path);
   if (saved)
      dev->portwyn_cache_dirty = 0;
   close(lock);
}

/* Only the snapshot is mutated/exported by this worker. Vulkan permits
 * concurrent source-cache access during MergePipelineCaches; its destination
 * is private here. File locks, imports, serialization and fsync never hold
 * the live device cache lock or wait on a pipeline's reply path.
 */
static inline void *
portwyn_cache_worker_main(void *opaque)
{
   struct portwyn_cache_worker *worker = opaque;
   struct vkr_device *dev = worker->device;
   struct vkr_device snapshot = {0};
   snapshot.base = dev->base;
   snapshot.physical_device = dev->physical_device;
   snapshot.proc_table = dev->proc_table;
   snapshot.portwyn_cache = worker->snapshot;
   atomic_init(&snapshot.portwyn_cache_dirty, worker->dirty);
   memcpy(snapshot.portwyn_cache_path, dev->portwyn_cache_path,
          sizeof(snapshot.portwyn_cache_path));
   portwyn_cache_store(&snapshot);
   if (snapshot.portwyn_cache_dirty)
      atomic_fetch_add_explicit(&dev->portwyn_cache_dirty, worker->dirty,
                                memory_order_relaxed);
   dev->proc_table.DestroyPipelineCache(dev->base.handle.device,
                                        worker->snapshot, NULL);
   atomic_store_explicit(&worker->running, false, memory_order_release);
   return NULL;
}

/* Called after a pipeline create; never waits for a previous store or a
 * cross-worker file lock. Capture the caller's cache while its handle is valid.
 * New dirty increments after the exchange remain pending for the next store.
 */
static inline void
portwyn_cache_schedule(struct vkr_device *dev, VkPipelineCache source)
{
   struct portwyn_cache_worker *worker = dev->portwyn_cache_worker;
   if (!worker || !dev->portwyn_cache ||
       !atomic_load_explicit(&dev->portwyn_cache_dirty, memory_order_relaxed) ||
       !portwyn_cache_checkpoint_due(dev) || pthread_mutex_trylock(&worker->mutex))
      return;
   if (atomic_load_explicit(&worker->running, memory_order_acquire)) {
      pthread_mutex_unlock(&worker->mutex);
      return;
   }
   if (worker->joinable) {
      pthread_join(worker->thread, NULL);
      worker->joinable = false;
   }
   unsigned dirty = atomic_exchange_explicit(&dev->portwyn_cache_dirty, 0,
                                              memory_order_relaxed);
   VkPipelineCacheCreateInfo info = { .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO };
   VkPipelineCache snapshot = VK_NULL_HANDLE;
   VkResult result = dev->proc_table.CreatePipelineCache(dev->base.handle.device,
                                                        &info, NULL, &snapshot);
   if (result == VK_SUCCESS) {
      pthread_rwlock_rdlock(&dev->portwyn_cache_lock);
      VkPipelineCache sources[2] = { dev->portwyn_cache, source };
      unsigned count = source && source != dev->portwyn_cache ? 2 : 1;
      result = dev->proc_table.MergePipelineCaches(dev->base.handle.device,
                                                  snapshot, count, sources);
      pthread_rwlock_unlock(&dev->portwyn_cache_lock);
   }
   worker->device = dev;
   worker->snapshot = snapshot;
   worker->dirty = dirty;
   dev->portwyn_cache_checkpoint_ns = portwyn_cache_clock();
   if (result == VK_SUCCESS) {
      atomic_store_explicit(&worker->running, true, memory_order_release);
      if (!pthread_create(&worker->thread, NULL, portwyn_cache_worker_main, worker)) {
         worker->joinable = true;
         pthread_mutex_unlock(&worker->mutex);
         return;
      }
      atomic_store_explicit(&worker->running, false, memory_order_release);
   }
   if (snapshot)
      dev->proc_table.DestroyPipelineCache(dev->base.handle.device, snapshot, NULL);
   atomic_fetch_add_explicit(&dev->portwyn_cache_dirty, dirty, memory_order_relaxed);
   pthread_mutex_unlock(&worker->mutex);
}

static inline void
portwyn_cache_finish(struct vkr_device *dev, bool usable)
{
   struct portwyn_cache_worker *worker = dev->portwyn_cache_worker;
   if (worker) {
      if (worker->joinable)
         pthread_join(worker->thread, NULL);
      pthread_mutex_destroy(&worker->mutex);
      free(worker);
      dev->portwyn_cache_worker = NULL;
   }
   pthread_rwlock_wrlock(&dev->portwyn_cache_lock);
   if (usable && dev->portwyn_cache) {
      portwyn_cache_store(dev);
      dev->proc_table.DestroyPipelineCache(dev->base.handle.device, dev->portwyn_cache, NULL);
   }
   pthread_rwlock_unlock(&dev->portwyn_cache_lock);
   pthread_rwlock_destroy(&dev->portwyn_cache_lock);
}
#endif
