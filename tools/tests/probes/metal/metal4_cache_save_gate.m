/* SPDX-License-Identifier: MIT
 * Pipeline creation while the cache is saved in the background. Prints the
 * longest wait at the cache gate. Usage: metal4-cache-save-gate CACHE-DIR.
 * Needs the header with the KosmicKrisp patches applied. */
#include "portwyn_metal4_cache.h"
#include <stdatomic.h>

enum { THREADS = 8, EACH = 60 };
static id<MTL4Compiler> compiler;
static id<MTLDevice> device;
static PortwynMetal4Cache *cache;
static _Atomic uint64_t longest;
static _Atomic unsigned made;

static id<MTLComputePipelineState> make(unsigned seed)
{
   NSError *error = nil;
   NSMutableString *body = [NSMutableString string];
   for (unsigned i = 0; i < 12; i++)
      [body appendFormat:@"x=sin(x*%u.%uf)+exp(x-%u.0f);", seed + i + 1, i, i];
   NSString *source = [NSString stringWithFormat:
      @"#include <metal_stdlib>\nusing namespace metal; kernel void k(device float *b [[buffer(0)]], uint i [[thread_position_in_grid]]) { float x=b[i]; %@ b[i]=x; }", body];
   id<MTLLibrary> library = portwyn_metal4_library(compiler, source, MTLLanguageVersion4_0,
      MTLMathModeSafe, MTLMathFloatingPointFunctionsPrecise, &error);
   if (!library) { NSLog(@"%@", error); exit(1); }
   MTL4LibraryFunctionDescriptor *fn = [[MTL4LibraryFunctionDescriptor new] autorelease];
   fn.library = library; fn.name = @"k";
   MTL4ComputePipelineDescriptor *desc = [[MTL4ComputePipelineDescriptor new] autorelease];
   desc.computeFunctionDescriptor = fn;
   id<MTLComputePipelineState> state = portwyn_metal4_compute(compiler, desc, &error);
   if (!state) { NSLog(@"%@", error); exit(1); }
   [library release];
   return state;
}

static void *work(void *arg)
{
   unsigned base = (unsigned)(uintptr_t)arg;
   for (unsigned i = 0; i < EACH; i++) @autoreleasepool {
      double started = portwyn_metal4_clock();
      [cache begin];
      uint64_t waited = (uint64_t)((portwyn_metal4_clock() - started) * 1e9);
      [cache end:NO];
      uint64_t old = longest;
      while (waited > old && !atomic_compare_exchange_weak(&longest, &old, waited)) {}
      [make(base + i) release];
      made++;
   }
   return NULL;
}

int main(int argc, char **argv)
{
   if (argc != 2) return 2;
   setenv("PORTWYN_KK_METAL_CACHE_DIR", argv[1], 1);
   @autoreleasepool {
      device = MTLCreateSystemDefaultDevice();
      MTL4CompilerDescriptor *desc = [[MTL4CompilerDescriptor new] autorelease];
      cache = [[PortwynMetal4Cache alloc] initWithDevice:device descriptor:desc];
      cache->captureCompiler = [device newCompilerWithDescriptor:desc error:NULL];
      cache->captureQueue = dispatch_queue_create("capture", DISPATCH_QUEUE_SERIAL);
      compiler = [device newCompilerWithDescriptor:[[MTL4CompilerDescriptor new] autorelease] error:NULL];
      objc_setAssociatedObject(compiler, &portwyn_metal4_cache_key, cache, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
      pthread_t threads[THREADS];
      for (unsigned round = 0; round < 3; round++) {
         for (unsigned i = 0; i < THREADS; i++)
            pthread_create(&threads[i], NULL, work, (void *)(uintptr_t)(round * 100000 + i * 1000));
         for (unsigned i = 0; i < THREADS; i++) pthread_join(threads[i], NULL);
         dispatch_sync(cache->captureQueue, ^{});
      }
      [cache flush];
      NSUInteger indexed = 0;
      for (id keys in cache->archivePipelineKeys.allValues) indexed += [keys count];
      printf("made=%u indexed=%zu misses=%llu gate-max-ms=%.2f\n", made, (size_t)indexed,
         (unsigned long long)cache->misses, longest / 1e6);
      return indexed == made && !cache->misses ? 0 : 1;
   }
}
