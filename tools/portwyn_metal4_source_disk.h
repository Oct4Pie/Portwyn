/* SPDX-License-Identifier: MIT
 * Local, disposable MSL -> AIR cache. MTLLibrary's serializeToURL:error:
 * selector is NOT declared in the public SDK. This is the same guarded
 * runtime capability used by input capture, not a public Metal API promise.
 * No Xcode/toolchain process is used. Failure always recompiles the source.
 */
#pragma once
#include <sys/stat.h>

static char portwyn_metal4_source_disk_key;
static const uint64_t portwyn_metal4_source_file_limit = 64ull * 1024 * 1024;

static inline NSString *portwyn_metal4_source_disk_namespace(NSString *codegen, NSString *os)
{
   return portwyn_metal4_source_key([NSString stringWithFormat:@"source-libraries-v2:%@:%@", codegen, os]);
}

@interface PortwynMetal4SourceDisk : NSObject {
@public
   NSString *directory;
   uint64_t hits, misses, rejected, stores, failures, loadNs;
   uint64_t unscannedBytes;
   BOOL scanned;
}
@end
@implementation PortwynMetal4SourceDisk
- (void)dealloc { [directory release]; [super dealloc]; }
@end

static inline PortwynMetal4SourceDisk *portwyn_metal4_source_disk(PortwynMetal4Cache *cache)
{
   if (!cache || !cache->directory) return nil;
   @synchronized(cache) {
      PortwynMetal4SourceDisk *disk = objc_getAssociatedObject(cache, &portwyn_metal4_source_disk_key);
      if (disk) return disk;
      disk = [[[PortwynMetal4SourceDisk alloc] init] autorelease];
      /* Source/options bind the library contents, codegen binds its consumers,
       * and the OS build binds Apple's compiler. GPU name/architecture live in
       * the enclosing device directory. Unidentified builds don't persist. */
#ifdef PORTWYN_KK_CODEGEN_ID
#define PORTWYN_SOURCE_STRINGIFY_(x) #x
#define PORTWYN_SOURCE_STRINGIFY(x) PORTWYN_SOURCE_STRINGIFY_(x)
      const char codegen[] = PORTWYN_SOURCE_STRINGIFY(PORTWYN_KK_CODEGEN_ID);
      _Static_assert(sizeof(codegen) == 65, "codegen SHA-256 required");
      {
         NSString *identity = portwyn_metal4_source_disk_namespace(
            [NSString stringWithUTF8String:codegen], NSProcessInfo.processInfo.operatingSystemVersionString);
         disk->directory = [[[cache->directory stringByAppendingPathComponent:@"source-libraries-v2"]
            stringByAppendingPathComponent:identity] retain];
         if (![[NSFileManager defaultManager] createDirectoryAtPath:disk->directory
            withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions:@0700} error:NULL]) {
            [disk->directory release]; disk->directory = nil;
         }
      }
#undef PORTWYN_SOURCE_STRINGIFY
#undef PORTWYN_SOURCE_STRINGIFY_
#endif
      objc_setAssociatedObject(cache, &portwyn_metal4_source_disk_key, disk, OBJC_ASSOCIATION_RETAIN);
      return disk;
   }
}

/* All source-library generations share at most 1/4 of the existing device
 * budget (max 1 GiB). The archive pruner reserves that share below; app-wide
 * storage cleanup also sees these ordinary files. Serialized payloads carry
 * their SHA-256 in the first 32 bytes; reject truncation/corruption before Metal.
 * A source/options SHA names each file. Atomic rename publishes a whole record.
 */
static inline uint64_t portwyn_metal4_source_disk_budget(PortwynMetal4Cache *cache)
{
   return MIN(cache->diskBudget / 4, 1024ull * 1024 * 1024);
}

static inline void portwyn_metal4_source_disk_digest(NSString *key, const void *bytes, size_t size,
   unsigned char digest[CC_SHA256_DIGEST_LENGTH])
{
   CC_SHA256_CTX hash;
   CC_SHA256_Init(&hash);
   CC_SHA256_Update(&hash, key.UTF8String, (CC_LONG)strlen(key.UTF8String));
   CC_SHA256_Update(&hash, bytes, (CC_LONG)size);
   CC_SHA256_Final(digest, &hash);
}

/* Libraries of other drivers go first: this one never reads them. */
static inline void portwyn_metal4_source_disk_prune_tree(NSString *directory, NSString *current, uint64_t budget)
{
   NSString *root = [directory stringByAppendingPathComponent:@"source-libraries-v2"];
   if (!root) return;
   NSFileManager *fm = [NSFileManager defaultManager];
   /* v1 was keyed on signed driver bytes and is never read by this format. */
   [fm removeItemAtPath:[directory stringByAppendingPathComponent:@"source-libraries-v1"] error:NULL];
   NSString *own = current ? [current.lastPathComponent stringByAppendingString:@"/"] : nil;
   NSMutableDictionary *files = [NSMutableDictionary dictionary];
   NSDirectoryEnumerator *entries = [fm enumeratorAtPath:root];
   for (NSString *name in entries) {
      if (![name hasSuffix:@".aircache"] && ![name hasSuffix:@".tmp"]) continue;
      NSDictionary *attrs = entries.fileAttributes;
      if ([attrs[NSFileType] isEqual:NSFileTypeRegular]) files[name] = attrs;
   }
   NSArray *names = [[files allKeys] sortedArrayUsingComparator:^NSComparisonResult(NSString *a, NSString *b) {
      BOOL ownA = own && [a hasPrefix:own], ownB = own && [b hasPrefix:own];
      if (ownA != ownB) return ownA ? NSOrderedAscending : NSOrderedDescending;
      NSComparisonResult order = [([files[b] fileModificationDate] ?: [NSDate distantPast])
         compare:([files[a] fileModificationDate] ?: [NSDate distantPast])];
      return order == NSOrderedSame ? [b compare:a] : order;
   }];
   uint64_t total = 0;
   for (NSString *name in names) {
      uint64_t size = [files[name] fileSize];
      if (size > budget - total) [fm removeItemAtPath:[root stringByAppendingPathComponent:name] error:NULL];
      else total += size;
   }
}

static inline void portwyn_metal4_source_disk_prune(PortwynMetal4Cache *cache)
{
   PortwynMetal4SourceDisk *disk = objc_getAssociatedObject(cache, &portwyn_metal4_source_disk_key);
   if (disk) __atomic_store_n(&disk->unscannedBytes, 0, __ATOMIC_RELAXED);
   portwyn_metal4_source_disk_prune_tree(cache->directory, disk ? disk->directory : nil,
      portwyn_metal4_source_disk_budget(cache));
}

/* A scan reads every file, so one runs after the process's first new library
 * and then after each 1/16 of the budget, never on the compiling thread. */
static inline BOOL portwyn_metal4_source_disk_stored(PortwynMetal4Cache *cache,
   PortwynMetal4SourceDisk *disk, uint64_t size)
{
   uint64_t budget = portwyn_metal4_source_disk_budget(cache);
   uint64_t pending = __atomic_add_fetch(&disk->unscannedBytes, size, __ATOMIC_RELAXED);
   if (__atomic_exchange_n(&disk->scanned, YES, __ATOMIC_RELAXED) && pending < budget / 16) return NO;
   __atomic_store_n(&disk->unscannedBytes, 0, __ATOMIC_RELAXED);
   NSString *directory = cache->directory, *current = disk->directory;
   dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
      @autoreleasepool { portwyn_metal4_source_disk_prune_tree(directory, current, budget); }
   });
   return YES;
}

static inline id<MTLLibrary> portwyn_metal4_source_disk_library(PortwynMetal4Cache *cache, NSString *key,
   id<MTL4Compiler> compiler, MTL4LibraryDescriptor *desc, NSError **error, BOOL *diskHit)
{
   *diskHit = NO;
   PortwynMetal4SourceDisk *disk = key ? portwyn_metal4_source_disk(cache) : nil;
   NSString *path = disk && disk->directory ? [disk->directory stringByAppendingPathComponent:
      [key stringByAppendingString:@".aircache"]] : nil;
   double started = portwyn_metal4_clock();
   NSFileManager *fm = [NSFileManager defaultManager];
   if (path) {
      int fd = open(path.fileSystemRepresentation, O_RDONLY|O_NOFOLLOW|O_CLOEXEC);
      if (fd >= 0) {
         struct stat st;
         NSData *record = nil;
         if (!fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_size > CC_SHA256_DIGEST_LENGTH &&
             (uint64_t)st.st_size <= portwyn_metal4_source_file_limit) {
            NSMutableData *data = [NSMutableData dataWithLength:(NSUInteger)st.st_size];
            size_t done = 0;
            while (done < data.length) {
               ssize_t n = read(fd, (char *)data.mutableBytes + done, data.length - done);
               if (n < 0 && errno == EINTR) continue;
               if (n <= 0) break;
               done += (size_t)n;
            }
            if (done == data.length) record = data;
         }
         close(fd);
         unsigned char digest[CC_SHA256_DIGEST_LENGTH];
         if (record) portwyn_metal4_source_disk_digest(key, (const char *)record.bytes + sizeof(digest),
            record.length - sizeof(digest), digest);
         id<MTLLibrary> library = nil;
         if (record && !memcmp(record.bytes, digest, sizeof(digest))) {
            dispatch_data_t data = dispatch_data_create((const char *)record.bytes + sizeof(digest),
               record.length - sizeof(digest), NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            library = [cache->device newLibraryWithData:data error:NULL];
            dispatch_release(data);
         }
         if (library) {
            *diskHit = YES;
            __atomic_fetch_add(&disk->hits, 1, __ATOMIC_RELAXED);
            __atomic_fetch_add(&disk->loadNs, (uint64_t)((portwyn_metal4_clock()-started)*1e9), __ATOMIC_RELAXED);
            [fm setAttributes:@{NSFileModificationDate:[NSDate date]} ofItemAtPath:path error:NULL];
            if (cache->requestLogging) fprintf(stderr, "PORTWYN_METAL_SOURCE_DISK:key=%s:hit=1:load-ms=%.3f\n", key.UTF8String, (portwyn_metal4_clock()-started)*1000);
            return library;
         }
         __atomic_fetch_add(&disk->rejected, 1, __ATOMIC_RELAXED);
         [fm removeItemAtPath:path error:NULL];
      }
      __atomic_fetch_add(&disk->misses, 1, __ATOMIC_RELAXED);
   }
   if (cache) __atomic_fetch_add(&cache->sourceCalls, 1, __ATOMIC_RELAXED);
   portwyn_metal4_source_log(cache, key, desc.source, "begin", started, -1);
   double metalStarted = portwyn_metal4_clock();
   id<MTLLibrary> library = [compiler newLibraryWithDescriptor:desc error:error];
   if (cache) __atomic_fetch_add(&cache->sourceMetalNs,
      (uint64_t)((portwyn_metal4_clock()-metalStarted)*1e9), __ATOMIC_RELAXED);
   if (!library || !path) return library;
   if (![(id)library respondsToSelector:@selector(serializeToURL:error:)]) {
      __atomic_fetch_add(&disk->failures, 1, __ATOMIC_RELAXED);
      return library;
   }
   /* Capture and this layer use the same optional selector. Never reinterpret
    * the object as MTLDynamicLibrary or alter the executable library type. */
   NSString *temporary = [disk->directory stringByAppendingPathComponent:
      [NSString stringWithFormat:@".%@.tmp", NSUUID.UUID.UUIDString]];
   BOOL serialized = [(id)library serializeToURL:[NSURL fileURLWithPath:temporary] error:NULL];
   NSDictionary *attrs = [fm attributesOfItemAtPath:temporary error:NULL];
   uint64_t size = [attrs[NSFileSize] unsignedLongLongValue];
   NSData *bytes = serialized && size && size + CC_SHA256_DIGEST_LENGTH <=
      MIN(portwyn_metal4_source_file_limit, portwyn_metal4_source_disk_budget(cache)) ?
      [NSData dataWithContentsOfFile:temporary] : nil;
   [fm removeItemAtPath:temporary error:NULL];
   BOOL saved = NO;
   if (bytes) {
      unsigned char digest[CC_SHA256_DIGEST_LENGTH];
      portwyn_metal4_source_disk_digest(key, bytes.bytes, bytes.length, digest);
      NSMutableData *record = [NSMutableData dataWithBytes:digest length:sizeof(digest)];
      [record appendData:bytes];
      saved = [record writeToFile:path options:NSDataWritingAtomic error:NULL];
      if (saved) [fm setAttributes:@{NSFilePosixPermissions:@0600} ofItemAtPath:path error:NULL];
   }
   __atomic_fetch_add(saved ? &disk->stores : &disk->failures, 1, __ATOMIC_RELAXED);
   /* Bound storage even if all PSOs hit and no archive checkpoint is needed. */
   if (saved) portwyn_metal4_source_disk_stored(cache, disk, size + CC_SHA256_DIGEST_LENGTH);
   return library;
}

static inline void portwyn_metal4_source_disk_report(PortwynMetal4Cache *cache)
{
   PortwynMetal4SourceDisk *disk = objc_getAssociatedObject(cache, &portwyn_metal4_source_disk_key);
   if (!disk) return;
   fprintf(stderr, "PORTWYN_METAL_CACHE:source-disk-hits=%llu:source-disk-misses=%llu:source-disk-rejected=%llu:source-disk-stores=%llu:source-disk-failures=%llu:source-disk-load-ms=%.3f\n",
      (unsigned long long)__atomic_load_n(&disk->hits, __ATOMIC_RELAXED),
      (unsigned long long)__atomic_load_n(&disk->misses, __ATOMIC_RELAXED),
      (unsigned long long)__atomic_load_n(&disk->rejected, __ATOMIC_RELAXED),
      (unsigned long long)__atomic_load_n(&disk->stores, __ATOMIC_RELAXED),
      (unsigned long long)__atomic_load_n(&disk->failures, __ATOMIC_RELAXED),
      __atomic_load_n(&disk->loadNs, __ATOMIC_RELAXED)/1e6);
}
