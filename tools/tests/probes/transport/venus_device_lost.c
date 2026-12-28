/* A fence that cannot be submitted finishes, in order, and the VMM hears of
 * the loss through the context's own shared page. Links the built renderer. */
#include "proxy/proxy_context.c"

#include "venus/vkr_context.h"
#include "venus/vkr_device.h"
#include "venus/vkr_queue.h"

#undef CHECK
#define CHECK(cond)                                                            \
   do {                                                                        \
      if (!(cond)) {                                                           \
         fprintf(stderr, "FAIL line %d: %s\n", __LINE__, #cond);               \
         return 1;                                                             \
      }                                                                        \
   } while (0)

static atomic_uint page[PROXY_CONTEXT_TIMELINE_COUNT + RENDER_CONTEXT_SHMEM_RING_WORDS];
static atomic_uint retired_count, lost_count;
static uint64_t retired[8];
static VkResult create_result, submit_result;
static atomic_bool waiting, first_done;

static void
retire(uint32_t ctx_id, uint32_t ring_idx, uint64_t fence_id)
{
   (void)ctx_id;
   (void)ring_idx;
   retired[retired_count] = fence_id;
   atomic_fetch_add(&retired_count, 1);
}

static void
device_lost(uint32_t ctx_id)
{
   if (ctx_id == 7)
      atomic_fetch_add(&lost_count, 1);
   /* What render_context_set_device_lost stores. */
   atomic_store(&page[PROXY_CONTEXT_TIMELINE_COUNT + 2], 1);
}

static VkResult VKAPI_CALL
create_fence(VkDevice dev, const VkFenceCreateInfo *info, const VkAllocationCallbacks *alloc,
             VkFence *fence)
{
   (void)dev;
   (void)info;
   (void)alloc;
   *fence = (VkFence)(uintptr_t)1;
   return create_result;
}

static VkResult VKAPI_CALL
reset_fences(VkDevice dev, uint32_t count, const VkFence *fences)
{
   (void)dev;
   (void)count;
   (void)fences;
   return VK_SUCCESS;
}

static VkResult VKAPI_CALL
queue_submit(VkQueue queue, uint32_t count, const VkSubmitInfo *info, VkFence fence)
{
   (void)queue;
   (void)count;
   (void)info;
   (void)fence;
   return submit_result;
}

static VkResult VKAPI_CALL
wait_fences(VkDevice dev, uint32_t count, const VkFence *fences, VkBool32 all, uint64_t timeout)
{
   (void)dev;
   (void)count;
   (void)fences;
   (void)all;
   (void)timeout;
   atomic_store(&waiting, true);
   while (!atomic_load(&first_done))
      usleep(1000);
   return VK_SUCCESS;
}

static bool
wait_retired(unsigned count)
{
   for (int i = 0; i < 2000 && atomic_load(&retired_count) < count; i++)
      usleep(1000);
   return atomic_load(&retired_count) == count;
}

static int
run(VkResult create, VkResult submit)
{
   static struct vkr_context ctx;
   static struct vkr_device dev;
   memset(&ctx, 0, sizeof(ctx));
   memset(&dev, 0, sizeof(dev));
   retired_count = lost_count = 0;
   atomic_store(&waiting, false);
   atomic_store(&first_done, false);
   atomic_store(&page[PROXY_CONTEXT_TIMELINE_COUNT + 2], 0);

   ctx.ctx_id = 7;
   ctx.retire_fence = retire;
   ctx.device_lost = device_lost;
   mtx_init(&ctx.ring_mutex, mtx_plain);
   list_inithead(&ctx.rings);
   mtx_init(&dev.free_sync_mutex, mtx_plain);
   list_inithead(&dev.free_syncs);
   dev.proc_table.CreateFence = create_fence;
   dev.proc_table.ResetFences = reset_fences;
   dev.proc_table.QueueSubmit = queue_submit;
   dev.proc_table.WaitForFences = wait_fences;

   struct vkr_queue *queue = vkr_queue_create(&ctx, &dev, 0, 0, 0, (VkQueue)(uintptr_t)1);
   CHECK(queue);

   struct proxy_context proxy = { .timeline_seqnos = page };
   create_result = submit_result = VK_SUCCESS;
   CHECK(vkr_queue_sync_submit(queue, 0, 1, 100));
   CHECK(!proxy_context_is_device_lost(&proxy.base));

   while (!atomic_load(&waiting))
      usleep(1000);

   create_result = create;
   submit_result = submit;
   CHECK(vkr_queue_sync_submit(queue, 0, 1, 101));
   CHECK(lost_count >= 1 && proxy_context_is_device_lost(&proxy.base));
   CHECK(atomic_load(&dev.pipeline_failed) == (submit != VK_ERROR_DEVICE_LOST));
   usleep(20000);
   CHECK(!retired_count); /* The earlier fence is still running. */

   atomic_store(&first_done, true);
   CHECK(wait_retired(2));
   CHECK(retired[0] == 100 && retired[1] == 101);
   vkr_queue_destroy(&ctx, queue);
   return 0;
}

int
main(void)
{
   if (run(VK_ERROR_OUT_OF_HOST_MEMORY, VK_SUCCESS) ||
       run(VK_SUCCESS, VK_ERROR_OUT_OF_DEVICE_MEMORY) ||
       run(VK_SUCCESS, VK_ERROR_DEVICE_LOST))
      return 1;
   puts("venus device loss: failed fences finish in order and are reported");
   return 0;
}
