/* Costs and results a Vulkan program sees through Venus. No shaders are timed.
 *
 *   venus_costs             limits, bind results, submit, wait and memory times
 *   venus_costs submit      without the memory times
 *   venus_costs sync        a call that needs a reply, alone and behind recorded work
 *   venus_costs order [freed [between]]   new memory made while the GPU uses other memory
 *   venus_costs killed [timeline|record]   kill the renderer while this runs. The program
 *                           must be told, clean up and leave through vkDestroyDevice.
 *                           Older waits must end and queries must give safe values.
 *   venus_costs wait        wake-ups of a long wait, and the delay after its signal
 *   venus_costs loss        a pipeline that can't be built must end in DEVICE_LOST
 *
 * Build: cc -O2 -I<Vulkan headers> venus_costs.c -ldl -lpthread -o venus_costs */
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#include <dlfcn.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

#define FUNCTIONS(X) \
   X(GetPhysicalDeviceProperties) X(GetPhysicalDeviceMemoryProperties) X(CreateDevice) \
   X(GetDeviceQueue) X(CreateCommandPool) X(AllocateCommandBuffers) X(BeginCommandBuffer) \
   X(EndCommandBuffer) X(CmdFillBuffer) X(CmdPipelineBarrier) X(QueueSubmit) X(CreateFence) \
   X(WaitForFences) X(GetFenceStatus) X(ResetFences) X(CreateBuffer) X(DestroyBuffer) \
   X(GetBufferMemoryRequirements) X(AllocateMemory) X(FreeMemory) X(MapMemory) X(BindBufferMemory2) \
   X(DeviceWaitIdle) X(CreateShaderModule) X(CreatePipelineLayout) X(CreateComputePipelines) \
   X(CmdBindPipeline) X(CmdDispatch) X(CreateSemaphore) X(WaitSemaphores) \
   X(FreeCommandBuffers) X(DestroyCommandPool) X(DestroyFence) X(DestroySemaphore) X(DestroyDevice) \
   X(CreateQueryPool) X(DestroyQueryPool) X(CmdResetQueryPool) X(CmdWriteTimestamp) \
   X(GetQueryPoolResults) X(DestroyInstance) \
   X(CreateImage) X(DestroyImage) X(GetImageSubresourceLayout) X(GetImageMemoryRequirements2) \
   X(GetImageSparseMemoryRequirements2) X(BindImageMemory2) X(GetDescriptorSetLayoutSupport) \
   X(GetDeviceMemoryCommitment) X(GetBufferDeviceAddress) X(GetPhysicalDeviceMemoryProperties2) \
   X(GetPhysicalDeviceFormatProperties2) X(GetPhysicalDeviceExternalBufferProperties) \
   X(GetPhysicalDeviceSparseImageFormatProperties2) X(CreateRenderPass) X(DestroyRenderPass) \
   X(GetRenderAreaGranularity) X(SignalSemaphore) \
   X(GetDeviceImageMemoryRequirements) X(GetDeviceBufferMemoryRequirements) \
   X(GetDeviceImageSparseMemoryRequirements) X(GetImageSubresourceLayout2) \
   X(GetDeviceImageSubresourceLayout) X(GetRenderingAreaGranularity) \
   X(CreateHeadlessSurfaceEXT) X(DestroySurfaceKHR) X(GetPhysicalDeviceSurfaceFormatsKHR) \
   X(GetPhysicalDeviceSurfaceCapabilitiesKHR) X(CreateSwapchainKHR) X(DestroySwapchainKHR) \
   X(AcquireNextImageKHR)
#define X(name) static PFN_vk##name vk##name;
FUNCTIONS(X)
#undef X

static VkInstance instance;
static int has_budget;
static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandPool pool;
static unsigned bad_results;

#define CHECK(call) do { VkResult r_ = (call); if (r_) { printf("FAIL %s: %d\n", #call, r_); exit(1); } } while (0)

static double now(void)
{
   struct timespec t;
   clock_gettime(CLOCK_MONOTONIC, &t);
   return t.tv_sec * 1e6 + t.tv_nsec / 1e3;
}

static int compare(const void *a, const void *b)
{
   const double x = *(const double *)a, y = *(const double *)b;
   return (x > y) - (x < y);
}

static void report(const char *name, double *us, unsigned count)
{
   double sum = 0;
   for (unsigned i = 0; i < count; i++)
      sum += us[i];
   qsort(us, count, sizeof(*us), compare);
   printf("%-34s n=%u mean=%.1f p50=%.1f p95=%.1f max=%.1f us\n", name, count,
          sum / count, us[count / 2], us[count * 95 / 100], us[count - 1]);
}

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags flags)
{
   VkPhysicalDeviceMemoryProperties memory;
   vkGetPhysicalDeviceMemoryProperties(physical, &memory);
   for (uint32_t i = 0; i < memory.memoryTypeCount; i++)
      if (bits & (1u << i) && (memory.memoryTypes[i].propertyFlags & flags) == flags)
         return i;
   printf("FAIL no memory type\n");
   exit(1);
}

static VkBuffer buffer(VkDeviceSize size)
{
   VkBuffer result;
   CHECK(vkCreateBuffer(device, &(VkBufferCreateInfo){
      .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT}, NULL, &result));
   VkMemoryRequirements need;
   vkGetBufferMemoryRequirements(device, result, &need);
   VkDeviceMemory memory;
   CHECK(vkAllocateMemory(device, &(VkMemoryAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = need.size,
      .memoryTypeIndex = memory_type(need.memoryTypeBits, 0)}, NULL, &memory));
   VkResult status = (VkResult)12345;
   const VkBindMemoryStatus out = {
      .sType = VK_STRUCTURE_TYPE_BIND_MEMORY_STATUS, .pResult = &status};
   CHECK(vkBindBufferMemory2(device, 1, &(VkBindBufferMemoryInfo){
      .sType = VK_STRUCTURE_TYPE_BIND_BUFFER_MEMORY_INFO, .pNext = &out, .buffer = result, .memory = memory}));
   if (status != VK_SUCCESS && !bad_results++)
      printf("FAIL bind result was not written\n");
   return result;
}

static VkCommandBuffer commands(void)
{
   VkCommandBuffer result;
   CHECK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
      .commandBufferCount = 1}, &result));
   return result;
}

static void begin(VkCommandBuffer cmd)
{
   CHECK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}));
}

static VkFence fence(void)
{
   VkFence result;
   CHECK(vkCreateFence(device, &(VkFenceCreateInfo){.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}, NULL, &result));
   return result;
}

static VkResult submit(VkCommandBuffer cmd, VkFence done)
{
   return vkQueueSubmit(queue, 1, &(VkSubmitInfo){.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
      .commandBufferCount = 1, .pCommandBuffers = &cmd}, done);
}

static void costs(int memory)
{
   enum { FRAMES = 200, GROUPS = 6, FILLS = 400, SMALL = 64 };
   static double call[FRAMES * GROUPS], wait[FRAMES], poll[FRAMES], frame[FRAMES];
   VkBuffer small = buffer(1 << 20);
   VkCommandBuffer cmd[GROUPS];
   for (unsigned i = 0; i < GROUPS; i++)
      cmd[i] = commands();
   VkFence done = fence();

   /* A frame of six recorded and submitted groups, the last with a fence. */
   for (unsigned f = 0; f < FRAMES; f++) {
      const double start = now();
      for (unsigned g = 0; g < GROUPS; g++) {
         begin(cmd[g]);
         for (unsigned i = 0; i < FILLS; i++)
            vkCmdFillBuffer(cmd[g], small, i * 256, 256, f);
         CHECK(vkEndCommandBuffer(cmd[g]));
         const double before = now();
         CHECK(submit(cmd[g], g == GROUPS - 1 ? done : VK_NULL_HANDLE));
         call[f * GROUPS + g] = now() - before;
      }
      double before = now();
      CHECK(vkWaitForFences(device, 1, &done, VK_TRUE, UINT64_MAX));
      wait[f] = now() - before;
      before = now();
      CHECK(vkGetFenceStatus(device, done));
      poll[f] = now() - before;
      frame[f] = now() - start;
      CHECK(vkResetFences(device, 1, &done));
   }
   report("submit call", call, FRAMES * GROUPS);
   report("fence wait", wait, FRAMES);
   report("status of a finished fence", poll, FRAMES);
   report("frame of 6 submits", frame, FRAMES);

   if (!memory)
      return;

   /* New mapped memory with the GPU idle, then busy for a while. */
   const VkDeviceSize large_size = 256u << 20;
   VkBuffer large = buffer(large_size);
   VkCommandBuffer heavy = commands();
   begin(heavy);
   for (unsigned i = 0; i < 40; i++) {
      vkCmdFillBuffer(heavy, large, 0, large_size, i);
      vkCmdPipelineBarrier(heavy, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 1,
         &(VkMemoryBarrier){.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
            .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT},
         0, NULL, 0, NULL);
   }
   CHECK(vkEndCommandBuffer(heavy));
   const uint32_t type = memory_type(~0u, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
   for (unsigned busy = 0; busy < 2; busy++) {
      double alloc[SMALL], map[SMALL], release[SMALL], gpu = 0;
      for (unsigned i = 0; i < SMALL; i++) {
         double start = now();
         if (busy)
            CHECK(submit(heavy, done));
         VkDeviceMemory memory;
         void *data;
         double before = now();
         CHECK(vkAllocateMemory(device, &(VkMemoryAllocateInfo){
            .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = 4u << 20,
            .memoryTypeIndex = type}, NULL, &memory));
         alloc[i] = now() - before;
         before = now();
         CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, &data));
         memset(data, 1, 4096);
         map[i] = now() - before;
         before = now();
         vkFreeMemory(device, memory, NULL);
         release[i] = now() - before;
         if (busy) {
            CHECK(vkWaitForFences(device, 1, &done, VK_TRUE, UINT64_MAX));
            CHECK(vkResetFences(device, 1, &done));
            gpu += now() - start;
         }
      }
      report(busy ? "allocate, GPU busy" : "allocate, GPU idle", alloc, SMALL);
      report(busy ? "map and touch, GPU busy" : "map and touch, GPU idle", map, SMALL);
      report(busy ? "free, GPU busy" : "free, GPU idle", release, SMALL);
      if (busy)
         printf("GPU work around each: %.1f us\n", gpu / SMALL);
   }
   CHECK(vkDeviceWaitIdle(device));
}

static double cpu_now(void)
{
   struct timespec t;
   clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t);
   return t.tv_sec * 1e6 + t.tv_nsec / 1e3;
}

static void sync_calls(void)
{
   enum { CALLS = 2000, FILLS = 400 };
   static const unsigned groups[] = {0, 1, 4, 16};
   static double call[CALLS];
   VkBuffer small = buffer(1 << 20);
   VkCommandBuffer cmd[16];
   for (unsigned i = 0; i < 16; i++) {
      cmd[i] = commands();
      begin(cmd[i]);
      for (unsigned f = 0; f < FILLS; f++)
         vkCmdFillBuffer(cmd[i], small, f * 256, 256, f);
      CHECK(vkEndCommandBuffer(cmd[i]));
   }
   for (unsigned g = 0; g < 4; g++) {
      const unsigned count = groups[g] ? CALLS / 10 : CALLS;
      double cpu = 0;
      for (unsigned i = 0; i < count; i++) {
         for (unsigned j = 0; j < groups[g]; j++)
            CHECK(submit(cmd[j], VK_NULL_HANDLE));
         const double before = now(), used = cpu_now();
         VkBuffer made;
         CHECK(vkCreateBuffer(device, &(VkBufferCreateInfo){
            .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 4096,
            .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT}, NULL, &made));
         call[i] = now() - before;
         cpu += cpu_now() - used;
         vkDestroyBuffer(device, made, NULL);
         if (groups[g])
            CHECK(vkDeviceWaitIdle(device));
      }
      char name[64];
      snprintf(name, sizeof(name), "reply behind %u submits", groups[g]);
      report(name, call, count);
      printf("  thread CPU per call: %.1f us\n", cpu / count);
   }
   CHECK(vkDeviceWaitIdle(device));
}

/* On macOS, IMPORT=1 imports the program's own memory and unmaps it right after
 * the free, as the renderer does for the guest. */
static int import;
static struct { VkDeviceMemory memory; void *data; VkDeviceSize size; } imported[64];

static VkDeviceMemory mapped(VkDeviceSize size, uint32_t **data)
{
   VkDeviceMemory memory;
   VkImportMemoryHostPointerInfoEXT host = {
      .sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_HOST_POINTER_INFO_EXT,
      .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_HOST_ALLOCATION_BIT_EXT};
   if (import) {
      host.pHostPointer = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0);
      if (host.pHostPointer == MAP_FAILED)
         exit(1);
   }
   CHECK(vkAllocateMemory(device, &(VkMemoryAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = import ? &host : NULL, .allocationSize = size,
      .memoryTypeIndex = memory_type(~0u, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)}, NULL, &memory));
   if (import) {
      unsigned i = 0;
      while (imported[i].memory)
         i++;
      imported[i].memory = memory;
      imported[i].data = *data = host.pHostPointer;
      imported[i].size = size;
   } else {
      CHECK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, (void **)data));
   }
   return memory;
}

static void release(VkDeviceMemory memory)
{
   vkFreeMemory(device, memory, NULL);
   for (unsigned i = 0; import && i < 64; i++) {
      if (imported[i].memory == memory) {
         munmap(imported[i].data, imported[i].size);
         imported[i].memory = VK_NULL_HANDLE;
         break;
      }
   }
}

/* A mapped buffer the GPU can fill, and commands that fill it for a while. */
struct target {
   VkBuffer buffer;
   VkDeviceMemory memory;
   uint32_t *data;
   VkDeviceSize size;
};

static struct target target(VkDeviceSize size)
{
   struct target t = {.size = size};
   CHECK(vkCreateBuffer(device, &(VkBufferCreateInfo){
      .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT}, NULL, &t.buffer));
   VkMemoryRequirements need;
   vkGetBufferMemoryRequirements(device, t.buffer, &need);
   t.memory = mapped(need.size, &t.data);
   CHECK(vkBindBufferMemory2(device, 1, &(VkBindBufferMemoryInfo){
      .sType = VK_STRUCTURE_TYPE_BIND_BUFFER_MEMORY_INFO, .buffer = t.buffer, .memory = t.memory}));
   return t;
}

static void drop(struct target *t)
{
   vkDestroyBuffer(device, t->buffer, NULL);
   release(t->memory);
}

static VkCommandBuffer fills(const struct target *t, unsigned count, uint32_t last)
{
   VkCommandBuffer cmd = commands();
   begin(cmd);
   for (unsigned i = 0; i < count; i++) {
      vkCmdFillBuffer(cmd, t->buffer, 0, t->size, i + 1 == count ? last : 0xee000000u | i);
      vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 1,
         &(VkMemoryBarrier){.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
            .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT},
         0, NULL, 0, NULL);
   }
   CHECK(vkEndCommandBuffer(cmd));
   return cmd;
}

/* One word in each 64 KiB: page faults would outlast the GPU work. */
enum { STEP = 16384 };

static unsigned differ(const uint32_t *data, VkDeviceSize size, uint32_t want)
{
   unsigned count = 0;
   for (VkDeviceSize i = 0; i < size / 4; i += STEP)
      count += data[i] != want;
   return count;
}

static void mark(uint32_t *data, VkDeviceSize size, uint32_t value)
{
   for (VkDeviceSize i = 0; i < size / 4; i += STEP)
      data[i] = value;
}

/* While the GPU fills one buffer, free other mapped memory, make new memory
 * and submit again. With "freed", also free the buffer the GPU is filling and
 * take its place at once. Vulkan doesn't allow a program to do that, but the
 * late writes must still not reach the new memory. "between" submits once
 * after that free, before the new memory.
 * The fill takes four times as long as the rest of a round, 40 ms at least.
 * More than the 4 GiB mapping window is mapped in all, so ranges are reused. */
static int reuse_order(int freed, int between)
{
   enum { ROUNDS = 80, MADE = 8, TRIAL = 4 };
   enum { FREE, MAP, TOUCH, SUBMIT, WAIT, STEPS };
   const VkDeviceSize big = 64u << 20, small = 4u << 20;
   VkFence done = fence(), second = fence();
   double spent[STEPS] = {0}, at, want = 40e3, mapped_bytes = 0;
   unsigned count = 8, overlapped = 0, busy_made = 0;
   unsigned wrong_made = 0, wrong_filled = 0, wrong_second = 0, old = 0;
#define STEP_DONE(step) do { const double t_ = now(); spent[step] += t_ - at; at = t_; } while (0)

   VkFence third = fence();
   unsigned zero = 0, filled = 0, else_ = 0;
   uint32_t *spare;
   VkDeviceMemory spare_memory = mapped(small, &spare);
   mark(spare, small, 0xdddddddd);
   struct target other = target(small);
   /* The trial rounds time the processor's part, with little GPU work. */
   for (unsigned r = 0; r < TRIAL + ROUNDS; r++) {
      if (r == TRIAL) {
         double cpu = 0;
         for (unsigned i = 0; i < WAIT; i++)
            cpu += spent[i] / TRIAL;
         if (4 * cpu > want)
            want = 4 * cpu > 400e3 ? 400e3 : 4 * cpu;
         struct target t = target(big);
         for (;;) {
            VkCommandBuffer cmd = fills(&t, count, 1);
            double took = 0;
            for (unsigned i = 0; i < 2; i++) {
               const double before = now();
               CHECK(submit(cmd, done));
               CHECK(vkWaitForFences(device, 1, &done, VK_TRUE, UINT64_MAX));
               took = now() - before;
               CHECK(vkResetFences(device, 1, &done));
            }
            if (took >= want || count >= 1u << 16) {
               printf("a round takes %.1f ms without the GPU, %u fills of 64 MiB take %.1f ms\n",
                      cpu / 1e3, count, took / 1e3);
               break;
            }
            const double scale = 1.2 * want / (took > 1 ? took : 1);
            count = count * (scale > 16 ? 16 : scale) + 1;
         }
         drop(&t);
         memset(spent, 0, sizeof(spent));
         overlapped = busy_made = 0;
         mapped_bytes = 0;
      }
      const uint32_t id = 0xa0000000u | r;
      struct target t = target(big);
      VkCommandBuffer cmd = fills(&t, count, id);
      at = now();
      CHECK(submit(cmd, done));
      STEP_DONE(SUBMIT);

      uint32_t *heir = NULL;
      VkDeviceMemory heir_memory = VK_NULL_HANDLE;
      if (freed) {
         drop(&t);
         STEP_DONE(FREE);
         if (between) {
            CHECK(submit(fills(&other, 1, id), third));
            STEP_DONE(SUBMIT);
         }
         heir_memory = mapped(big, &heir);
         STEP_DONE(MAP);
         old += differ(heir, big, 0);
         mark(heir, big, 0xcccccccc);
         STEP_DONE(TOUCH);
         mapped_bytes += big;
      }
      uint32_t *made[MADE];
      VkDeviceMemory made_memory[MADE];
      for (unsigned m = 0; m < MADE; m++) {
         release(spare_memory);
         STEP_DONE(FREE);
         made_memory[m] = mapped(small, &made[m]);
         STEP_DONE(MAP);
         old += differ(made[m], small, 0);
         mark(made[m], small, 0xb0000000u | r << 8 | m);
         STEP_DONE(TOUCH);
         spare_memory = mapped(small, &spare);
         STEP_DONE(MAP);
         mark(spare, small, 0xdddddddd);
         STEP_DONE(TOUCH);
      }
      busy_made += vkGetFenceStatus(device, done) == VK_NOT_READY;
      /* The frees above must not hold or reorder this one. */
      at = now();
      VkCommandBuffer after = fills(&other, 1, id);
      CHECK(submit(after, second));
      STEP_DONE(SUBMIT);
      overlapped += vkGetFenceStatus(device, done) == VK_NOT_READY;

      const VkResult result = vkWaitForFences(device, 2, (VkFence[]){done, second}, VK_TRUE, 10000000000ull);
      STEP_DONE(WAIT);
      if (result) {
         printf("FAIL wait: %d in round %u%s\n", result, r,
                freed ? "; the driver did not survive the early free, new memory was not checked" : "");
         return 1;
      }
      CHECK(vkResetFences(device, 2, (VkFence[]){done, second}));
      if (freed && between) {
         CHECK(vkWaitForFences(device, 1, &third, VK_TRUE, UINT64_MAX));
         CHECK(vkResetFences(device, 1, &third));
      }
      if (freed) {
         wrong_made += differ(heir, big, 0xcccccccc);
         for (VkDeviceSize i = 0; i < big / 4; i += STEP) {
            const uint32_t word = heir[i];
            zero += word == 0;
            filled += word >> 24 == 0xee || word == id;
            else_ += word && word != 0xcccccccc && word >> 24 != 0xee && word != id;
         }
      }
      else
         wrong_filled += differ(t.data, big, id);
      wrong_second += differ(other.data, small, id);
      for (unsigned m = 0; m < MADE; m++) {
         wrong_made += differ(made[m], small, 0xb0000000u | r << 8 | m);
         release(made_memory[m]);
      }
      mapped_bytes += big + 2.0 * MADE * small;
      if (freed)
         release(heir_memory);
      else
         drop(&t);
   }
   const int reused = mapped_bytes > 4.0 * (1u << 30);
   printf("ms per round: free %.2f, map %.2f, touch %.2f, submit %.2f, wait %.2f\n",
          spent[FREE] / ROUNDS / 1e3, spent[MAP] / ROUNDS / 1e3, spent[TOUCH] / ROUNDS / 1e3,
          spent[SUBMIT] / ROUNDS / 1e3, spent[WAIT] / ROUNDS / 1e3);
   printf("rounds still running after the new memory: %u, after the next submit: %u of %u\n",
          busy_made, overlapped, ROUNDS);
   printf("mapped in all: %.1f GiB, ranges %s\n", mapped_bytes / (1u << 30), reused ? "reused" : "not reused");
   printf("wrong words: new memory %u, first submit %u, second submit %u; new words not zero: %u\n",
          wrong_made, wrong_filled, wrong_second, old);
   if (freed && wrong_made)
      printf("in the reused block: %u from the GPU, %u zero, %u other\n", filled, zero, else_);
   if (wrong_made || wrong_filled || wrong_second || old)
      printf("FAIL memory was shared\n");
   if (overlapped < ROUNDS / 2)
      printf("FAIL the GPU was not busy, nothing was tested\n");
   if (!reused)
      printf("FAIL too little was mapped to reuse a range\n");
   return wrong_made || wrong_filled || wrong_second || old || overlapped < ROUNDS / 2 || !reused;
}

enum { KILLED_FENCE, KILLED_TIMELINE, KILLED_RECORD };

static VkCommandBuffer kept_cmd;
static VkFence kept_fence;
static VkQueryPool kept_queries;

static VkQueryPool query_pool(void)
{
   VkQueryPool result = VK_NULL_HANDLE;
   const VkResult status = vkCreateQueryPool(device, &(VkQueryPoolCreateInfo){
      .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
      .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 1}, NULL, &result);
   return status ? VK_NULL_HANDLE : result;
}

/* One frame that makes everything it uses. Nothing here may end the program.
 * Making objects may fail after the loss; older ones are used then. */
static VkResult killed_frame(int mode, VkBuffer target, VkSemaphore semaphore, uint64_t value, int gone)
{
   VkCommandBuffer cmd = VK_NULL_HANDLE;
   VkFence done = VK_NULL_HANDLE;
   VkBuffer extra = VK_NULL_HANDLE;
   VkDeviceMemory memory = VK_NULL_HANDLE;
   VkQueryPool queries = VK_NULL_HANDLE;
   VkMemoryRequirements need = {0};
   const double start = now();
   VkResult result = vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
      .commandBufferCount = 1}, &cmd);
   if (result) {
      if (!gone || result != VK_ERROR_DEVICE_LOST)
         return result;
      cmd = kept_cmd;
   }
   if (vkCreateFence(device, &(VkFenceCreateInfo){.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}, NULL, &done))
      done = VK_NULL_HANDLE;
   queries = query_pool();
   const VkFence used_fence = done ? done : kept_fence;
   const VkQueryPool used_queries = queries ? queries : kept_queries;
   if (!vkCreateBuffer(device, &(VkBufferCreateInfo){.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
          .size = 1 << 16, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT}, NULL, &extra)) {
      vkGetBufferMemoryRequirements(device, extra, &need);
      const uint32_t type = memory_type(need.memoryTypeBits ? need.memoryTypeBits : ~0u,
                                        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
      void *data;
      if (need.size && !vkAllocateMemory(device, &(VkMemoryAllocateInfo){.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
             .allocationSize = need.size, .memoryTypeIndex = type}, NULL, &memory) &&
          !vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, &data))
         memset(data, 1, 1 << 16);
   }
   do {
      const VkResult begun = vkBeginCommandBuffer(cmd,
         &(VkCommandBufferBeginInfo){.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO});
      if (begun) {
         printf("FAIL vkBeginCommandBuffer: %d\n", begun);
         bad_results++;
         result = begun;
         goto out;
      }
      vkCmdResetQueryPool(cmd, used_queries, 0, 1);
      for (unsigned i = 0; i < (mode == KILLED_RECORD ? 4000 : 40); i++)
         vkCmdFillBuffer(cmd, target, 0, mode == KILLED_RECORD ? 4096 : VK_WHOLE_SIZE, i);
      vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, used_queries, 0);
      result = vkEndCommandBuffer(cmd);
      if (result) {
         printf("FAIL vkEndCommandBuffer: %d\n", result);
         bad_results++;
         goto out;
      }
   } while (mode == KILLED_RECORD && !gone && now() - start < 500e3);
   result = vkQueueSubmit(queue, 1, &(VkSubmitInfo){.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
      .pNext = &(VkTimelineSemaphoreSubmitInfo){.sType = VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
         .signalSemaphoreValueCount = 1, .pSignalSemaphoreValues = &value},
      .commandBufferCount = 1, .pCommandBuffers = &cmd,
      .signalSemaphoreCount = 1, .pSignalSemaphores = &semaphore}, used_fence);
   if (!result || gone) {
      if (mode == KILLED_TIMELINE)
         result = vkWaitSemaphores(device, &(VkSemaphoreWaitInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            .semaphoreCount = 1, .pSemaphores = &semaphore, .pValues = &value}, UINT64_MAX);
      else
         result = vkWaitForFences(device, 1, &used_fence, VK_TRUE, UINT64_MAX);
   }
   if (!result || gone) {
      uint64_t stamp;
      const VkResult query = vkGetQueryPoolResults(device, used_queries, 0, 1, sizeof(stamp), &stamp, sizeof(stamp),
         VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT);
      if (!result || query != VK_ERROR_DEVICE_LOST)
         result = query;
      if (mode == KILLED_TIMELINE)
         vkWaitForFences(device, 1, &used_fence, VK_TRUE, UINT64_MAX);
   }
out:
   vkDestroyBuffer(device, extra, NULL);
   vkFreeMemory(device, memory, NULL);
   vkDestroyQueryPool(device, queries, NULL);
   vkDestroyFence(device, done, NULL);
   if (cmd != kept_cmd)
      vkFreeCommandBuffers(device, pool, 1, &cmd);
   return result;
}

/* Things made before the loss that are used after it. */
static VkImage kept_image, kept_unbound;
static VkDeviceMemory kept_memory;
static VkRenderPass kept_pass;
static VkSurfaceKHR kept_surface;
static VkSwapchainKHR kept_chain;

struct waiter {
   const char *name;
   pthread_t thread;
   VkSemaphore semaphore;
   VkFence fence;
   uint64_t timeout;
   VkResult result;
   atomic_int done;
};
static struct waiter waiters[4];
static unsigned waiter_count;

static void *wait_thread(void *data)
{
   struct waiter *w = data;
   uint32_t index;
   if (w->semaphore)
      w->result = vkWaitSemaphores(device, &(VkSemaphoreWaitInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
         .semaphoreCount = 1, .pSemaphores = &w->semaphore, .pValues = &(uint64_t){1}}, w->timeout);
   else if (!strcmp(w->name, "acquire"))
      w->result = vkAcquireNextImageKHR(device, kept_chain, w->timeout, VK_NULL_HANDLE, w->fence, &index);
   else
      w->result = vkWaitForFences(device, 1, &w->fence, VK_TRUE, w->timeout);
   atomic_store(&w->done, 1);
   return NULL;
}

static VkSemaphore timeline_semaphore(void)
{
   VkSemaphore result;
   CHECK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
      .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
      .pNext = &(VkSemaphoreTypeCreateInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
         .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE}}, NULL, &result));
   return result;
}

static void start_waiter(const char *name, VkSemaphore semaphore, VkFence done, uint64_t timeout)
{
   struct waiter *w = &waiters[waiter_count++];
   *w = (struct waiter){.name = name, .semaphore = semaphore, .fence = done, .timeout = timeout};
   if (pthread_create(&w->thread, NULL, wait_thread, w))
      exit(1);
}

static VkImageCreateInfo image_info(uint32_t width, VkImageTiling tiling)
{
   return (VkImageCreateInfo){.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
      .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM, .extent = {width, 64, 1},
      .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = tiling,
      .usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT};
}

static void before_loss(int headless)
{
   VkImageCreateInfo info = image_info(64, VK_IMAGE_TILING_LINEAR);
   CHECK(vkCreateImage(device, &info, NULL, &kept_image));
   CHECK(vkCreateImage(device, &info, NULL, &kept_unbound));
   VkMemoryRequirements2 need = {.sType = VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2};
   vkGetImageMemoryRequirements2(device, &(VkImageMemoryRequirementsInfo2){
      .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2, .image = kept_image}, &need);
   CHECK(vkAllocateMemory(device, &(VkMemoryAllocateInfo){.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
      .allocationSize = need.memoryRequirements.size,
      .memoryTypeIndex = memory_type(need.memoryRequirements.memoryTypeBits, 0)}, NULL, &kept_memory));
   CHECK(vkBindImageMemory2(device, 1, &(VkBindImageMemoryInfo){.sType = VK_STRUCTURE_TYPE_BIND_IMAGE_MEMORY_INFO,
      .image = kept_image, .memory = kept_memory}));
   CHECK(vkCreateRenderPass(device, &(VkRenderPassCreateInfo){.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
      .subpassCount = 1, .pSubpasses = &(VkSubpassDescription){0}}, NULL, &kept_pass));

   start_waiter("timeline wait", timeline_semaphore(), VK_NULL_HANDLE, UINT64_MAX);
   start_waiter("fence wait", VK_NULL_HANDLE, fence(), UINT64_MAX);
   start_waiter("hour-long wait", timeline_semaphore(), VK_NULL_HANDLE, 3600000000000ull);
   if (!headless) {
      printf("no headless surface: acquire not tested\n");
      return;
   }
   CHECK(vkCreateHeadlessSurfaceEXT(instance, &(VkHeadlessSurfaceCreateInfoEXT){
      .sType = VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT}, NULL, &kept_surface));
   uint32_t count = 1;
   VkSurfaceFormatKHR format;
   vkGetPhysicalDeviceSurfaceFormatsKHR(physical, kept_surface, &count, &format);
   VkSurfaceCapabilitiesKHR caps;
   CHECK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(physical, kept_surface, &caps));
   VkResult result = vkCreateSwapchainKHR(device, &(VkSwapchainCreateInfoKHR){.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
      .surface = kept_surface, .minImageCount = caps.minImageCount, .imageFormat = format.format,
      .imageColorSpace = format.colorSpace, .imageExtent = {64, 64}, .imageArrayLayers = 1,
      .imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, .preTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
      .compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, .presentMode = VK_PRESENT_MODE_FIFO_KHR}, NULL, &kept_chain);
   if (result != VK_SUCCESS) {
      printf("no headless swapchain (%d): acquire not tested\n", result);
      kept_chain = VK_NULL_HANDLE;
      return;
   }
   /* Take every image. The next acquire waits for a present. */
   result = VK_SUCCESS;
   for (unsigned i = 0, misses = 0; i < 64 && misses < 3; i++) {
      VkFence got = fence();
      uint32_t index;
      result = vkAcquireNextImageKHR(device, kept_chain, 0, VK_NULL_HANDLE, got, &index);
      if (result == VK_NOT_READY || result == VK_TIMEOUT)
         misses++;
      else if (result == VK_SUCCESS)
         CHECK(vkWaitForFences(device, 1, &got, VK_TRUE, UINT64_MAX));
      else
         CHECK(result);
      vkDestroyFence(device, got, NULL);
   }
   start_waiter("acquire", VK_NULL_HANDLE, fence(), UINT64_MAX);
}

static void expect(int good, const char *what)
{
   if (!good) {
      printf("FAIL after the loss: %s\n", what);
      bad_results++;
   }
}

#define POISON(type, name, stype) \
   type name; memset(&name, 0xaa, sizeof(name)); name.sType = stype; name.pNext = NULL

static int safe(const VkMemoryRequirements *m)
{
   return m->size == 0 && m->alignment == 1 && m->memoryTypeBits == 0;
}

static int zero(const void *data, size_t size)
{
   const uint8_t *bytes = data;
   for (size_t i = 0; i < size; i++)
      if (bytes[i])
         return 0;
   return 1;
}

/* Calls that return nothing must still write their output. */
static void queries_after_loss(VkBuffer target)
{
   const VkImageCreateInfo info = image_info(4096 + 256, VK_IMAGE_TILING_OPTIMAL);
   const VkImageSubresource part = {.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT};
   uint32_t count;
   for (unsigned again = 0; again < 2; again++) {
      if (vkGetDeviceImageMemoryRequirements) {
         POISON(VkMemoryRequirements2, need, VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2);
         POISON(VkMemoryDedicatedRequirements, alone, VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS);
         need.pNext = &alone;
         vkGetDeviceImageMemoryRequirements(device, &(VkDeviceImageMemoryRequirements){
            .sType = VK_STRUCTURE_TYPE_DEVICE_IMAGE_MEMORY_REQUIREMENTS, .pCreateInfo = &info}, &need);
         expect(safe(&need.memoryRequirements) && need.pNext == &alone && !alone.prefersDedicatedAllocation &&
                !alone.requiresDedicatedAllocation, "vkGetDeviceImageMemoryRequirements");
         POISON(VkMemoryRequirements2, size, VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2);
         vkGetDeviceBufferMemoryRequirements(device, &(VkDeviceBufferMemoryRequirements){
            .sType = VK_STRUCTURE_TYPE_DEVICE_BUFFER_MEMORY_REQUIREMENTS,
            .pCreateInfo = &(VkBufferCreateInfo){.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = 12345,
               .usage = VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT}}, &size);
         expect(safe(&size.memoryRequirements), "vkGetDeviceBufferMemoryRequirements");
         count = 0xaaaaaaaa;
         vkGetDeviceImageSparseMemoryRequirements(device, &(VkDeviceImageMemoryRequirements){
            .sType = VK_STRUCTURE_TYPE_DEVICE_IMAGE_MEMORY_REQUIREMENTS, .pCreateInfo = &info}, &count, NULL);
         expect(count == 0, "vkGetDeviceImageSparseMemoryRequirements");
      }
      VkSubresourceLayout layout;
      memset(&layout, 0xaa, sizeof(layout));
      vkGetImageSubresourceLayout(device, kept_image, &part, &layout);
      expect(zero(&layout, sizeof(layout)), "vkGetImageSubresourceLayout");
      if (vkGetImageSubresourceLayout2) {
         POISON(VkSubresourceLayout2, two, VK_STRUCTURE_TYPE_SUBRESOURCE_LAYOUT_2);
         vkGetImageSubresourceLayout2(device, kept_image, &(VkImageSubresource2){
            .sType = VK_STRUCTURE_TYPE_IMAGE_SUBRESOURCE_2, .imageSubresource = part}, &two);
         expect(zero(&two.subresourceLayout, sizeof(layout)), "vkGetImageSubresourceLayout2");
         POISON(VkSubresourceLayout2, three, VK_STRUCTURE_TYPE_SUBRESOURCE_LAYOUT_2);
         vkGetDeviceImageSubresourceLayout(device, &(VkDeviceImageSubresourceInfo){
            .sType = VK_STRUCTURE_TYPE_DEVICE_IMAGE_SUBRESOURCE_INFO, .pCreateInfo = &info,
            .pSubresource = &(VkImageSubresource2){.sType = VK_STRUCTURE_TYPE_IMAGE_SUBRESOURCE_2,
               .imageSubresource = part}}, &three);
         expect(zero(&three.subresourceLayout, sizeof(layout)), "vkGetDeviceImageSubresourceLayout");
         VkExtent2D area = {0, 0};
         vkGetRenderingAreaGranularity(device, &(VkRenderingAreaInfo){
            .sType = VK_STRUCTURE_TYPE_RENDERING_AREA_INFO}, &area);
         expect(area.width == 1 && area.height == 1, "vkGetRenderingAreaGranularity");
      }
      count = 0xaaaaaaaa;
      vkGetImageSparseMemoryRequirements2(device, &(VkImageSparseMemoryRequirementsInfo2){
         .sType = VK_STRUCTURE_TYPE_IMAGE_SPARSE_MEMORY_REQUIREMENTS_INFO_2, .image = kept_image}, &count, NULL);
      expect(count == 0, "vkGetImageSparseMemoryRequirements2");
      VkDeviceSize committed = 0xaaaaaaaa;
      vkGetDeviceMemoryCommitment(device, kept_memory, &committed);
      expect(committed == 0, "vkGetDeviceMemoryCommitment");
      VkExtent2D area = {0, 0};
      vkGetRenderAreaGranularity(device, kept_pass, &area);
      expect(area.width == 1 && area.height == 1, "vkGetRenderAreaGranularity");
      POISON(VkDescriptorSetLayoutSupport, support, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_SUPPORT);
      vkGetDescriptorSetLayoutSupport(device, &(VkDescriptorSetLayoutCreateInfo){
         .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO}, &support);
      expect(support.supported == VK_FALSE, "vkGetDescriptorSetLayoutSupport");
      expect(vkGetBufferDeviceAddress(device, &(VkBufferDeviceAddressInfo){
         .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = target}) == 0, "vkGetBufferDeviceAddress");
      POISON(VkFormatProperties2, format, VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2);
      vkGetPhysicalDeviceFormatProperties2(physical, VK_FORMAT_R16G16B16_SSCALED, &format);
      expect(zero(&format.formatProperties, sizeof(format.formatProperties)), "vkGetPhysicalDeviceFormatProperties2");
      POISON(VkExternalBufferProperties, external, VK_STRUCTURE_TYPE_EXTERNAL_BUFFER_PROPERTIES);
      vkGetPhysicalDeviceExternalBufferProperties(physical, &(VkPhysicalDeviceExternalBufferInfo){
         .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO,
         .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT,
         .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT}, &external);
      expect(external.externalMemoryProperties.externalMemoryFeatures == 0, "vkGetPhysicalDeviceExternalBufferProperties");
      count = 0xaaaaaaaa;
      vkGetPhysicalDeviceSparseImageFormatProperties2(physical, &(VkPhysicalDeviceSparseImageFormatInfo2){
         .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SPARSE_IMAGE_FORMAT_INFO_2, .format = info.format,
         .type = info.imageType, .samples = info.samples, .usage = info.usage, .tiling = info.tiling}, &count, NULL);
      expect(count == 0, "vkGetPhysicalDeviceSparseImageFormatProperties2");
      POISON(VkPhysicalDeviceMemoryBudgetPropertiesEXT, budget, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT);
      POISON(VkPhysicalDeviceMemoryProperties2, memory, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2);
      memory.pNext = &budget;
      vkGetPhysicalDeviceMemoryProperties2(physical, &memory);
      if (has_budget)
         expect(budget.heapUsage[0] == 0 && budget.heapBudget[0] == memory.memoryProperties.memoryHeaps[0].size,
                "VkPhysicalDeviceMemoryBudgetPropertiesEXT");
   }
   expect(vkBindImageMemory2(device, 1, &(VkBindImageMemoryInfo){.sType = VK_STRUCTURE_TYPE_BIND_IMAGE_MEMORY_INFO,
      .image = kept_unbound, .memory = kept_memory}) == VK_ERROR_DEVICE_LOST, "vkBindImageMemory2");
}

/* Waits that began before the loss. Nothing will signal them. */
static int waiters_after_loss(void)
{
   unsigned stuck = 0;
   const double start = now();
   for (unsigned i = 0; i < waiter_count; i++) {
      struct waiter *w = &waiters[i];
      while (!atomic_load(&w->done) && now() - start < 5e6)
         usleep(1000);
      if (!atomic_load(&w->done)) {
         printf("FAIL %s that began before the loss still waits after 5 s\n", w->name);
         bad_results++;
         stuck++;
         continue;
      }
      pthread_join(w->thread, NULL);
      printf("%s ended with %d\n", w->name, w->result);
      if (w->result != VK_ERROR_DEVICE_LOST)
         bad_results++;
      vkDestroySemaphore(device, w->semaphore, NULL);
      vkDestroyFence(device, w->fence, NULL);
   }
   return stuck;
}

static void *signal_later(void *data)
{
   struct { VkSemaphore semaphore; double seconds, at; } *s = data;
   usleep((useconds_t)(s->seconds * 1e6));
   s->at = now();
   CHECK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO,
      .semaphore = s->semaphore, .value = 1}));
   return NULL;
}

/* A long wait must sleep, and end as soon as it is signalled. */
static void long_waits(void)
{
   enum { SHORT = 100 };
   double delay[SHORT + 1];
   for (unsigned i = 0; i <= SHORT; i++) {
      struct { VkSemaphore semaphore; double seconds, at; } s = {timeline_semaphore(), i < SHORT ? 0.02 : 10.5, 0};
      struct rusage before, after;
      pthread_t thread;
      if (pthread_create(&thread, NULL, signal_later, &s))
         exit(1);
#ifdef RUSAGE_THREAD
      getrusage(RUSAGE_THREAD, &before);
#else
      getrusage(RUSAGE_SELF, &before);
#endif
      CHECK(vkWaitSemaphores(device, &(VkSemaphoreWaitInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
         .semaphoreCount = 1, .pSemaphores = &s.semaphore, .pValues = &(uint64_t){1}}, UINT64_MAX));
      const double end = now();
#ifdef RUSAGE_THREAD
      getrusage(RUSAGE_THREAD, &after);
#else
      getrusage(RUSAGE_SELF, &after);
#endif
      pthread_join(thread, NULL);
      delay[i] = end - s.at;
      if (i == SHORT)
         printf("a wait of 10.5 s slept %ld times and ended %.0f us after the signal\n",
                after.ru_nvcsw - before.ru_nvcsw, delay[i]);
      vkDestroySemaphore(device, s.semaphore, NULL);
   }
   report("wait, signal to return", delay, SHORT);
}

static int killed(int mode, int headless)
{
   VkBuffer target = buffer(64u << 20);
   VkSemaphore semaphore = timeline_semaphore();
   kept_cmd = commands();
   kept_fence = fence();
   kept_queries = query_pool();
   before_loss(headless);
   printf("running\n");
   fflush(stdout);
   const double start = now();
   VkResult result = VK_SUCCESS;
   double before = start;
   uint64_t value = 0;
   while (!result && now() - start < 60e6) {
      before = now();
      result = killed_frame(mode, target, semaphore, ++value, 0);
   }
   printf("result %d after %llu frames, %.0f ms into the last one\n", result,
          (unsigned long long)value, (now() - before) / 1e3);
   fflush(stdout);
   if (result != VK_ERROR_DEVICE_LOST) {
      printf("FAIL no lost device within 60 s\n");
      return 1;
   }
   before = now();
   for (unsigned i = 0; i < 200; i++) {
      result = killed_frame(mode, target, semaphore, ++value, 1);
      if (result != VK_ERROR_DEVICE_LOST) {
         printf("FAIL frame %u after the loss: %d\n", i, result);
         bad_results++;
         break;
      }
   }
   printf("200 more frames took %.0f ms\n", (now() - before) / 1e3);
   queries_after_loss(target);
   if (waiters_after_loss())
      return 1;
   fflush(stdout);
   before = now();
   vkDeviceWaitIdle(device);
   if (kept_chain) {
      vkDestroySwapchainKHR(device, kept_chain, NULL);
      vkDestroySurfaceKHR(instance, kept_surface, NULL);
   }
   vkDestroyRenderPass(device, kept_pass, NULL);
   vkDestroyImage(device, kept_image, NULL);
   vkDestroyImage(device, kept_unbound, NULL);
   vkFreeMemory(device, kept_memory, NULL);
   vkDestroyFence(device, kept_fence, NULL);
   vkDestroyQueryPool(device, kept_queries, NULL);
   vkDestroySemaphore(device, semaphore, NULL);
   vkDestroyBuffer(device, target, NULL);
   vkDestroyCommandPool(device, pool, NULL);
   vkDestroyDevice(device, NULL);
   vkDestroyInstance(instance, NULL);
   printf("device and instance destroyed in %.0f ms\n", (now() - before) / 1e3);
   return 0;
}

/* An empty compute shader whose entry point is "main". */
static const uint32_t shader[] = {
   0x07230203, 0x00010000, 0, 5, 0,
   0x00020011, 1, 0x0003000e, 0, 1,
   0x0005000f, 5, 3, 0x6e69616d, 0,
   0x00060010, 3, 17, 1, 1, 1,
   0x00020013, 1, 0x00030021, 2, 1,
   0x00050036, 1, 3, 0, 2, 0x000200f8, 4, 0x000100fd, 0x00010038,
};

static int loss(void)
{
   VkShaderModule module;
   VkPipelineLayout layout;
   CHECK(vkCreateShaderModule(device, &(VkShaderModuleCreateInfo){
      .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof(shader), .pCode = shader}, NULL, &module));
   CHECK(vkCreatePipelineLayout(device, &(VkPipelineLayoutCreateInfo){
      .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO}, NULL, &layout));
   VkCommandBuffer cmd[2] = {commands(), commands()};
   const char *names[2] = {"main", "missing"};
   VkFence done = fence();
   for (unsigned i = 0; i < 2; i++) {
      VkPipeline pipeline = VK_NULL_HANDLE;
      VkResult result = vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &(VkComputePipelineCreateInfo){
         .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = layout,
         .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                   .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = names[i]}}, NULL, &pipeline);
      printf("pipeline \"%s\": %d\n", names[i], result);
      if (result)
         return i == 0;   /* reported at once: nothing was deferred */
      begin(cmd[i]);
      vkCmdBindPipeline(cmd[i], VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
      vkCmdDispatch(cmd[i], 1, 1, 1);
      result = vkEndCommandBuffer(cmd[i]);
      if (result) {
         printf("end: %d\n", result);
         return i == 0 || result != VK_ERROR_DEVICE_LOST;
      }
      if (!i) {
         CHECK(submit(cmd[0], done));
         CHECK(vkWaitForFences(device, 1, &done, VK_TRUE, UINT64_MAX));
         CHECK(vkGetFenceStatus(device, done));
         CHECK(vkResetFences(device, 1, &done));
      }
   }
   const VkResult first = submit(cmd[1], done);
   const VkResult waited = first ? first : vkWaitForFences(device, 1, &done, VK_TRUE, 10000000000ull);
   const VkResult next = submit(cmd[0], VK_NULL_HANDLE);
   printf("bad submit: %d, wait: %d, next submit: %d\n", first, waited, next);
   if (waited != VK_ERROR_DEVICE_LOST || next != VK_ERROR_DEVICE_LOST) {
      printf("FAIL the lost device was not reported\n");
      return 1;
   }
   return 0;
}

static void no_answer(int signal)
{
   static const char text[] = "FAIL no answer for 90 s\n";
   (void)signal;
   (void)!write(1, text, sizeof(text) - 1);
   _exit(1);
}

static int has_extension(const VkExtensionProperties *list, uint32_t count, const char *name)
{
   for (uint32_t i = 0; i < count; i++)
      if (!strcmp(list[i].extensionName, name))
         return 1;
   return 0;
}

int main(int argc, char **argv)
{
   setvbuf(stdout, NULL, _IOLBF, 0);
   import = getenv("IMPORT") != NULL;
   void *library = dlopen(getenv("VULKAN_LIBRARY") ? getenv("VULKAN_LIBRARY") : "libvulkan.so.1", RTLD_NOW);
   if (!library) {
      printf("FAIL %s\n", dlerror());
      return 1;
   }
   PFN_vkGetInstanceProcAddr get = (PFN_vkGetInstanceProcAddr)dlsym(library, "vkGetInstanceProcAddr");
   if (!get) /* a driver without the loader */
      get = (PFN_vkGetInstanceProcAddr)dlsym(library, "vk_icdGetInstanceProcAddr");
   PFN_vkCreateInstance create = (PFN_vkCreateInstance)get(NULL, "vkCreateInstance");
   static VkExtensionProperties known[512];
   uint32_t known_count = 512;
   PFN_vkEnumerateInstanceExtensionProperties instance_extensions =
      (PFN_vkEnumerateInstanceExtensionProperties)get(NULL, "vkEnumerateInstanceExtensionProperties");
   instance_extensions(NULL, &known_count, known);
   int headless = argc > 1 && !strcmp(argv[1], "killed") &&
      has_extension(known, known_count, VK_KHR_SURFACE_EXTENSION_NAME) &&
      has_extension(known, known_count, VK_EXT_HEADLESS_SURFACE_EXTENSION_NAME);
   CHECK(create(&(VkInstanceCreateInfo){.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
      .enabledExtensionCount = headless ? 2 : 0, .ppEnabledExtensionNames = (const char *[]){
         VK_KHR_SURFACE_EXTENSION_NAME, VK_EXT_HEADLESS_SURFACE_EXTENSION_NAME},
      .pApplicationInfo = &(VkApplicationInfo){.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
         .apiVersion = VK_API_VERSION_1_4}}, NULL, &instance));
#define X(name) vk##name = (PFN_vk##name)get(instance, "vk" #name);
   FUNCTIONS(X)
#undef X
   PFN_vkEnumeratePhysicalDevices enumerate =
      (PFN_vkEnumeratePhysicalDevices)get(instance, "vkEnumeratePhysicalDevices");
   uint32_t count = 1;
   VkResult result = enumerate(instance, &count, &physical);
   if ((result && result != VK_INCOMPLETE) || !count) {
      printf("FAIL no Vulkan device: %d\n", result);
      return 1;
   }
   VkPhysicalDeviceProperties properties;
   vkGetPhysicalDeviceProperties(physical, &properties);
   printf("device: %s\nmaxImageDimension2D: %u\n", properties.deviceName, properties.limits.maxImageDimension2D);

   if (properties.apiVersion < VK_API_VERSION_1_3)
      vkGetDeviceImageMemoryRequirements = NULL;
   if (properties.apiVersion < VK_API_VERSION_1_4)
      vkGetImageSubresourceLayout2 = NULL;
   PFN_vkEnumerateDeviceExtensionProperties device_extensions =
      (PFN_vkEnumerateDeviceExtensionProperties)get(instance, "vkEnumerateDeviceExtensionProperties");
   known_count = 512;
   device_extensions(physical, NULL, &known_count, known);
   headless = headless && has_extension(known, known_count, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
   has_budget = has_extension(known, known_count, VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);
   const char *extensions[2];
   uint32_t extension_count = 0;
   if (import)
      extensions[extension_count++] = VK_EXT_EXTERNAL_MEMORY_HOST_EXTENSION_NAME;
   if (headless)
      extensions[extension_count++] = VK_KHR_SWAPCHAIN_EXTENSION_NAME;

   const float priority = 1;
   CHECK(vkCreateDevice(physical, &(VkDeviceCreateInfo){.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
      .pNext = &(VkPhysicalDeviceTimelineSemaphoreFeatures){
         .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES, .timelineSemaphore = VK_TRUE},
      .queueCreateInfoCount = 1, .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){
         .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1, .pQueuePriorities = &priority},
      .enabledExtensionCount = extension_count, .ppEnabledExtensionNames = extensions},
      NULL, &device));
   vkGetDeviceQueue(device, 0, 0, &queue);
   CHECK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
      .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT}, NULL, &pool));
   if (argc > 1 && !strcmp(argv[1], "loss"))
      result = loss();
   else if (argc > 1 && !strcmp(argv[1], "killed"))
      {
      signal(SIGALRM, no_answer);
      alarm(90);
      result = killed(argc < 3 ? KILLED_FENCE : !strcmp(argv[2], "record") ? KILLED_RECORD : KILLED_TIMELINE, headless);
   }
   else if (argc > 1 && !strcmp(argv[1], "wait"))
      long_waits();
   else if (argc > 1 && !strcmp(argv[1], "sync"))
      sync_calls();
   else if (argc > 1 && !strcmp(argv[1], "order"))
      {
      signal(SIGALRM, no_answer);
      alarm(90);
      result = reuse_order(argc > 2, argc > 3);
   }
   else
      costs(argc < 2);
   result = result || bad_results;
   printf(result ? "failed\n" : "passed\n");
   fflush(stdout);
   _exit(result != 0);
}
