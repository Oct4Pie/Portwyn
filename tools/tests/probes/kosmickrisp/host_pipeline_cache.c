/* Exercise the production storage header with a deliberately tiny driver. */
#include <assert.h>
#include <errno.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <pthread.h>
#include <limits.h>
#include <stdatomic.h>
#define VK_NULL_HANDLE NULL
#define VK_UUID_SIZE 16
#define VK_SUCCESS 0
#define VK_PIPELINE_CACHE_HEADER_VERSION_ONE 1
#define VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO 1
#define VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES 2
#define VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2 3
typedef int VkResult;
typedef void *VkDevice;
typedef void *VkPhysicalDevice;
struct blob { uint32_t header[4]; uint8_t uuid[16]; uint64_t bits; };
typedef struct blob *VkPipelineCache;
typedef struct { uint32_t vendorID, deviceID; uint8_t pipelineCacheUUID[16]; } VkPhysicalDeviceProperties;
typedef struct { int sType; void *pNext; unsigned driverID; char driverName[32]; } VkPhysicalDeviceDriverProperties;
typedef struct { int sType; void *pNext; VkPhysicalDeviceProperties properties; } VkPhysicalDeviceProperties2;
typedef struct { int sType; size_t initialDataSize; const void *pInitialData; } VkPipelineCacheCreateInfo;
struct object { union { VkDevice device; VkPhysicalDevice physical_device; } handle; };
struct vkr_physical_device {
 struct object base;
 VkPhysicalDeviceProperties properties;
 struct { void (*GetPhysicalDeviceProperties2)(VkPhysicalDevice, VkPhysicalDeviceProperties2 *); } proc_table;
};
struct vkr_device {
 struct object base;
 struct vkr_physical_device *physical_device;
 pthread_rwlock_t portwyn_cache_lock;
 VkPipelineCache portwyn_cache;
 atomic_uint portwyn_cache_dirty;
 atomic_uint_fast64_t portwyn_cache_checkpoint_ns;
 struct portwyn_cache_worker *portwyn_cache_worker;
 char portwyn_cache_path[PATH_MAX];
 struct {
 VkResult (*CreatePipelineCache)(VkDevice, const VkPipelineCacheCreateInfo *, void *, VkPipelineCache *);
 void (*DestroyPipelineCache)(VkDevice, VkPipelineCache, void *);
 VkResult (*MergePipelineCaches)(VkDevice, VkPipelineCache, unsigned, const VkPipelineCache *);
 VkResult (*GetPipelineCacheData)(VkDevice, VkPipelineCache, size_t *, void *);
 } proc_table;
};
#define vkr_log(...) do { fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); } while (0)
#include "portwyn_pipeline_cache.h"
static struct vkr_physical_device physical;
static bool fail_export, oversize, reject_import;
static size_t export_size = sizeof(struct blob), imported_size;
static pthread_mutex_t export_mutex = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t export_cond = PTHREAD_COND_INITIALIZER;
static bool block_export, export_waiting;
static void props(VkPhysicalDevice unused, VkPhysicalDeviceProperties2 *p) {
 (void)unused; p->properties=physical.properties;
 VkPhysicalDeviceDriverProperties *driver=p->pNext;
 driver->driverID=7; strcpy(driver->driverName,"test-driver");
}
static VkResult create(VkDevice d, const VkPipelineCacheCreateInfo *i, void *a, VkPipelineCache *out) {
 (void)d; (void)a;
 if(reject_import && i->initialDataSize) return -1;
 *out=calloc(1,sizeof(**out)); assert(*out);
 (*out)->header[0]=32; (*out)->header[1]=1; (*out)->header[2]=11; (*out)->header[3]=22;
 memcpy((*out)->uuid,physical.properties.pipelineCacheUUID,16);
 if(i->initialDataSize) {
  assert(i->initialDataSize>=sizeof(**out));
  imported_size=i->initialDataSize;
  if(i->initialDataSize>sizeof(**out))
   assert(((const unsigned char *)i->pInitialData)[i->initialDataSize-1]==0x5a);
  memcpy(*out,i->pInitialData,sizeof(**out));
 }
 return VK_SUCCESS;
}
static void destroy(VkDevice d,VkPipelineCache c,void *a) { (void)d; (void)a; free(c); }
static VkResult merge(VkDevice d,VkPipelineCache c,unsigned count,const VkPipelineCache *src) {
 (void)d; for(unsigned i=0;i<count;i++) c->bits|=src[i]->bits; return VK_SUCCESS;
}
static VkResult data(VkDevice d,VkPipelineCache c,size_t *size,void *dst) {
 pthread_mutex_lock(&export_mutex);
 while(block_export) {
  export_waiting=true; pthread_cond_broadcast(&export_cond);
  pthread_cond_wait(&export_cond,&export_mutex);
 }
 pthread_mutex_unlock(&export_mutex);
 (void)d; if(fail_export) return -1;
 if(!dst) { *size=oversize ? SIZE_MAX : export_size; return VK_SUCCESS; }
 assert(*size>=export_size); memset(dst,0x5a,export_size);
 memcpy(dst,c,sizeof(*c)); *size=export_size; return VK_SUCCESS;
}
static struct vkr_device device(void) {
 struct vkr_device d={0}; d.physical_device=&physical;
 d.proc_table.CreatePipelineCache=create; d.proc_table.DestroyPipelineCache=destroy;
 d.proc_table.MergePipelineCaches=merge; d.proc_table.GetPipelineCacheData=data;
 return d;
}
int main(int argc,char **argv) {
 assert(argc==2); setenv("PORTWYN_VKR_CACHE_DIR",argv[1],1);
 physical.properties.vendorID=11; physical.properties.deviceID=22;
 memset(physical.properties.pipelineCacheUUID,0x55,16);
 physical.proc_table.GetPhysicalDeviceProperties2=props;
 struct vkr_device a=device(), b=device();
 portwyn_cache_init(&a); portwyn_cache_init(&b); assert(a.portwyn_cache && b.portwyn_cache);
 /* What a worker killed during a store leaves behind. */
 char stale[PATH_MAX+8]; snprintf(stale,sizeof(stale),"%s.tmp",a.portwyn_cache_path);
 FILE *left=fopen(stale,"w"); assert(left); fputs("torn",left); fclose(left);
 a.portwyn_cache->bits=1; a.portwyn_cache_dirty=1; portwyn_cache_store(&a);
 b.portwyn_cache->bits=2; b.portwyn_cache_dirty=1; portwyn_cache_store(&b);
 assert(access(stale,F_OK)!=0);
 struct vkr_device c=device(); portwyn_cache_init(&c); assert(c.portwyn_cache->bits==3);
 c.portwyn_cache->bits=4; c.portwyn_cache_dirty=1; fail_export=true; portwyn_cache_store(&c); fail_export=false;
 struct vkr_device e=device(); portwyn_cache_init(&e); assert(e.portwyn_cache->bits==3);
 oversize=true; e.portwyn_cache_dirty=1; portwyn_cache_store(&e); oversize=false;
 struct vkr_device f=device(); portwyn_cache_init(&f); assert(f.portwyn_cache->bits==3);
 physical.properties.pipelineCacheUUID[0]=0x44;
 struct vkr_device g=device(); portwyn_cache_init(&g); assert(g.portwyn_cache->bits==0);
 /* Reject truncated data, and leave the previous file intact on failed export. */
 FILE *file=fopen(g.portwyn_cache_path,"wb"); assert(file); fputs("bad",file); fclose(file);
 struct vkr_device h=device(); portwyn_cache_init(&h); assert(h.portwyn_cache->bits==0);
 a.portwyn_cache_dirty=b.portwyn_cache_dirty=c.portwyn_cache_dirty=0;
 e.portwyn_cache_dirty=f.portwyn_cache_dirty=g.portwyn_cache_dirty=h.portwyn_cache_dirty=0;
 portwyn_cache_finish(&a,true); portwyn_cache_finish(&b,true); portwyn_cache_finish(&c,true);
 portwyn_cache_finish(&e,true); portwyn_cache_finish(&f,true); portwyn_cache_finish(&g,true); portwyn_cache_finish(&h,true);
 /* A real blob above the old 64 MiB cutoff must survive both save and load.
  * Throttling periodic checkpoints must not suppress the final flush.
  */
 char large_root[PATH_MAX];
 assert(snprintf(large_root,sizeof(large_root),"%s/large",argv[1])<(int)sizeof(large_root));
 setenv("PORTWYN_VKR_CACHE_DIR",large_root,1);
 struct vkr_device large=device(); portwyn_cache_init(&large);
 assert(!portwyn_cache_checkpoint_due(&large));
 large.portwyn_cache_checkpoint_ns=portwyn_cache_clock()-PORTWYN_PIPELINE_CACHE_CHECKPOINT_NS;
 large.portwyn_cache_dirty=1;
 assert(!portwyn_cache_checkpoint_due(&large));
 large.portwyn_cache_dirty=PORTWYN_PIPELINE_CACHE_CHECKPOINT_PIPELINES;
 assert(portwyn_cache_checkpoint_due(&large));
 large.portwyn_cache_dirty=1;
 large.portwyn_cache_checkpoint_ns=portwyn_cache_clock()-PORTWYN_PIPELINE_CACHE_SMALL_CHECKPOINT_NS;
 assert(portwyn_cache_checkpoint_due(&large));
 export_size=65u*1024u*1024u;
 large.portwyn_cache->bits=8; large.portwyn_cache_dirty=1;
 portwyn_cache_finish(&large,true);
 imported_size=0;
 struct vkr_device reloaded=device(); portwyn_cache_init(&reloaded);
 assert(imported_size==export_size && reloaded.portwyn_cache->bits==8);
 assert(!portwyn_cache_checkpoint_due(&reloaded));
 portwyn_cache_finish(&reloaded,true);
 /* No fixed import ceiling: a sparse >1 GiB generation is mapped, validated,
  * and passed to the driver without allocating/reading a full-size copy.
  */
 struct vkr_device huge=device(); portwyn_cache_init(&huge);
 file=fopen(huge.portwyn_cache_path,"wb"); assert(file);
 assert(fwrite(huge.portwyn_cache,1,sizeof(struct blob),file)==sizeof(struct blob));
 off_t huge_size=(off_t)1024*1024*1024+4096;
 assert(!fseeko(file,huge_size-1,SEEK_SET)); assert(fputc(0x5a,file)!=EOF);
 assert(!fclose(file));
 imported_size=0;
 struct vkr_device huge_loaded=device(); portwyn_cache_init(&huge_loaded);
 assert(imported_size==(size_t)huge_size);
 portwyn_cache_finish(&huge_loaded,true); portwyn_cache_finish(&huge,true);
 /* Block the actual production persistence worker inside driver export.
  * The caller still returns, other compiles can hold the live read lock,
  * and subsequent dirty increments survive the completed snapshot.
  */
 char async_root[PATH_MAX];
 assert(snprintf(async_root,sizeof(async_root),"%s/async",argv[1])<(int)sizeof(async_root));
 setenv("PORTWYN_VKR_CACHE_DIR",async_root,1); export_size=sizeof(struct blob);
 struct vkr_device async=device(); portwyn_cache_init(&async);
 async.portwyn_cache->bits=16; async.portwyn_cache_dirty=512;
 async.portwyn_cache_checkpoint_ns=portwyn_cache_clock()-PORTWYN_PIPELINE_CACHE_CHECKPOINT_NS;
 block_export=true; portwyn_cache_schedule(&async,VK_NULL_HANDLE);
 pthread_mutex_lock(&export_mutex);
 while(!export_waiting) pthread_cond_wait(&export_cond,&export_mutex);
 pthread_mutex_unlock(&export_mutex);
 assert(!pthread_rwlock_tryrdlock(&async.portwyn_cache_lock));
 pthread_rwlock_unlock(&async.portwyn_cache_lock);
 async.portwyn_cache->bits|=32; atomic_fetch_add(&async.portwyn_cache_dirty,1);
 portwyn_cache_schedule(&async,VK_NULL_HANDLE);
 pthread_mutex_lock(&export_mutex); block_export=false;
 pthread_cond_broadcast(&export_cond); pthread_mutex_unlock(&export_mutex);
 pthread_join(async.portwyn_cache_worker->thread,NULL);
 async.portwyn_cache_worker->joinable=false;
 assert(async.portwyn_cache_dirty==1);
 portwyn_cache_finish(&async,true);
 struct vkr_device async_reload=device(); portwyn_cache_init(&async_reload);
 assert(async_reload.portwyn_cache->bits==48); portwyn_cache_finish(&async_reload,true);
 reject_import=true;
 struct vkr_device rejected=device(); portwyn_cache_init(&rejected);
 assert(rejected.portwyn_cache && rejected.portwyn_cache->bits==0);
 reject_import=false; portwyn_cache_finish(&rejected,true);
 puts("HOST_CACHE_STORAGE_PASS:cross-worker-merge,reload,export-failure,limit,UUID,truncation");
 puts("HOST_CACHE_LARGE_PASS:65MiB-save-reload,checkpoint-throttle,final-flush");
 puts("HOST_CACHE_ASYNC_PASS:nonblocking-reply,live-cache-readable,new-dirty-retained,final-flush");
 puts("HOST_CACHE_UNCAPPED_IMPORT_PASS:sparse-over-1GiB");
 puts("HOST_CACHE_REJECTED_GENERATION_PASS:fresh-cache-stays-enabled");
}
