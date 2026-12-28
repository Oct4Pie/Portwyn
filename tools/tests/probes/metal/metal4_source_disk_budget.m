/* CPU-only storage eviction and generation isolation. */
#include "portwyn_metal4_cache.h"
#undef NDEBUG
#include <assert.h>
int main(int argc, char **argv)
{
   assert(argc == 2);
   @autoreleasepool {
      PortwynMetal4Cache *cache = [[[PortwynMetal4Cache alloc] init] autorelease];
      cache->directory = [[NSString stringWithUTF8String:argv[1]] retain];
      cache->diskBudget = 4 * 1024 * 1024;
      NSString *root = [cache->directory stringByAppendingPathComponent:@"source-libraries-v2"];
      NSFileManager *fm = [NSFileManager defaultManager];
      NSString *legacy = [cache->directory stringByAppendingPathComponent:@"source-libraries-v1/old-binary"];
      assert([fm createDirectoryAtPath:legacy withIntermediateDirectories:YES attributes:nil error:NULL]);
      assert([[NSMutableData dataWithLength:600 * 1024] writeToFile:
         [legacy stringByAppendingPathComponent:@"unused.aircache"] atomically:YES]);
      for (unsigned i = 0; i < 3; i++) {
         NSString *generation = [root stringByAppendingPathComponent:i == 2 ? @"new-driver" : @"old-driver"];
         assert([fm createDirectoryAtPath:generation withIntermediateDirectories:YES attributes:nil error:NULL]);
         NSString *path = [generation stringByAppendingPathComponent:[NSString stringWithFormat:@"%u.aircache", i]];
         assert([[NSMutableData dataWithLength:600 * 1024] writeToFile:path atomically:YES]);
         assert([fm setAttributes:@{NSFileModificationDate:[NSDate dateWithTimeIntervalSince1970:100+i]}
            ofItemAtPath:path error:NULL]);
      }
      portwyn_metal4_source_disk_prune(cache);
      assert(![fm fileExistsAtPath:legacy]);
      unsigned count = 0;
      for (NSString *name in [fm enumeratorAtPath:root])
         if ([name hasSuffix:@".aircache"]) { count++; assert([name isEqual:@"new-driver/2.aircache"]); }
      assert(count == 1);
      NSString *orphan = [root stringByAppendingPathComponent:@"old-driver/.interrupted.tmp"];
      assert([[NSMutableData dataWithLength:2 * 1024 * 1024] writeToFile:orphan atomically:YES]);
      portwyn_metal4_source_disk_prune(cache);
      assert(![fm fileExistsAtPath:orphan]);
      assert(portwyn_metal4_source_disk_budget(cache) == 1024*1024);

      /* The next libraries don't scan until 1/16 of the budget is written, and
       * another driver's newer library goes before one of this driver. */
      PortwynMetal4SourceDisk *disk = [[[PortwynMetal4SourceDisk alloc] init] autorelease];
      disk->directory = [[root stringByAppendingPathComponent:@"this-driver"] retain];
      objc_setAssociatedObject(cache, &portwyn_metal4_source_disk_key, disk, OBJC_ASSOCIATION_RETAIN);
      assert([fm createDirectoryAtPath:disk->directory withIntermediateDirectories:YES attributes:nil error:NULL]);
      NSString *mine = [disk->directory stringByAppendingPathComponent:@"3.aircache"];
      assert([[NSMutableData dataWithLength:600 * 1024] writeToFile:mine atomically:YES]);
      assert([fm setAttributes:@{NSFileModificationDate:[NSDate dateWithTimeIntervalSince1970:50]}
         ofItemAtPath:mine error:NULL]);
      NSString *other = [root stringByAppendingPathComponent:@"new-driver/2.aircache"];
      assert(portwyn_metal4_source_disk_stored(cache, disk, 1024));
      for (unsigned i = 0; i < 500 && [fm fileExistsAtPath:other]; i++) usleep(10000);
      assert(![fm fileExistsAtPath:other] && [fm fileExistsAtPath:mine]);
      assert(!portwyn_metal4_source_disk_stored(cache, disk, 32 * 1024));
      assert(portwyn_metal4_source_disk_stored(cache, disk, 32 * 1024));
      assert(!portwyn_metal4_source_disk_stored(cache, disk, 1024));
      cache->diskBudget = 1;
      portwyn_metal4_source_disk_prune(cache);
      assert(![fm fileExistsAtPath:mine]);
      puts("METAL4_SOURCE_DISK_BUDGET_PASS:all-generations=1:recent-kept=1:byte-budget=1:oversize-removed=1:legacy-removed=1:own-kept=1:scans-bounded=1");
   }
}
