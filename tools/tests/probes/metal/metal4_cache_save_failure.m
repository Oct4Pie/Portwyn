/* Pipeline creation keeps going while archive saves fail. */
#include "portwyn_metal4_cache.h"
#undef NDEBUG
#include <assert.h>
#include <pthread.h>
#include <sys/file.h>
#include <sys/stat.h>

struct work { id<MTL4Compiler> compiler; id<MTLLibrary> library; unsigned index; };

static void *create_pipelines(void *opaque)
{
   struct work *work = opaque;
   @autoreleasepool {
      for (unsigned i = work->index; i < 200; i += 4) {
         MTL4LibraryFunctionDescriptor *fn = [[MTL4LibraryFunctionDescriptor new] autorelease];
         fn.library = work->library;
         fn.name = [NSString stringWithFormat:@"save_failure_%u", i];
         MTL4ComputePipelineDescriptor *desc = [[MTL4ComputePipelineDescriptor new] autorelease];
         desc.computeFunctionDescriptor = fn;
         id<MTLComputePipelineState> pipeline = portwyn_metal4_compute(work->compiler, desc, NULL);
         assert(pipeline);
         [pipeline release];
      }
   }
   return NULL;
}

int main(int argc, char **argv)
{
   assert(argc == 3);
   setenv("PORTWYN_KK_METAL_CACHE_DIR", argv[1], 1);
   @autoreleasepool {
      id<MTLDevice> device = MTLCreateSystemDefaultDevice();
      MTL4CompilerDescriptor *desc = [[MTL4CompilerDescriptor new] autorelease];
      PortwynMetal4Cache *cache = [[PortwynMetal4Cache alloc] initWithDevice:device descriptor:desc];
      id<MTL4Compiler> compiler = [device newCompilerWithDescriptor:desc error:NULL];
      assert(compiler && cache->directory);
      objc_setAssociatedObject(compiler, &portwyn_metal4_cache_key, cache, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
      NSMutableString *source = [NSMutableString stringWithString:@"#include <metal_stdlib>\nusing namespace metal;\n"];
      for (unsigned i = 0; i < 200; i++)
         [source appendFormat:@"kernel void save_failure_%u(device uint *o [[buffer(0)]], uint t [[thread_position_in_grid]]) { o[t] = t * 7 + %uu; }\n", i, i];
      id<MTLLibrary> library = portwyn_metal4_library(compiler, source, MTLLanguageVersion3_2,
         MTLMathModeSafe, MTLMathFloatingPointFunctionsPrecise, NULL);
      assert(library);
      const char *path = cache->directory.fileSystemRepresentation;
      if (!strcmp(argv[2], "readonly")) {
         assert(!chmod(path, 0500));
      } else if (!strcmp(argv[2], "deleted")) {
         assert([[NSFileManager defaultManager] removeItemAtPath:cache->directory error:NULL]);
      } else if (!strcmp(argv[2], "locked")) {
         int fd = open([cache->directory stringByAppendingPathComponent:@".lock"].fileSystemRepresentation,
                       O_RDWR | O_CREAT, 0600);
         assert(fd >= 0 && !flock(fd, LOCK_EX));
      }
      pthread_t threads[4];
      struct work work[4];
      for (unsigned i = 0; i < 4; i++) {
         work[i] = (struct work){compiler, library, i};
         assert(!pthread_create(&threads[i], NULL, create_pipelines, &work[i]));
      }
      for (unsigned i = 0; i < 4; i++) assert(!pthread_join(threads[i], NULL));
      /* A save was tried, and it stored nothing. */
      for (unsigned i = 0; i < 500 && !cache->saveFailed; i++) usleep(10000);
      assert(cache->saveFailed);
      chmod(path, 0700);
      assert(!portwyn_metal4_archive_names(cache->directory).count);
      puts("METAL4_SAVE_FAILURE_PASS:pipelines=200");
      fflush(stdout);
      _exit(0);
   }
}
