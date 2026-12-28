// Offline macOS 26 probe. Use three consecutive real frames per comparison.
// clang -O2 -arch arm64 -mmacosx-version-min=26.0 -fobjc-arc -framework Foundation
//   -framework CoreGraphics -framework ImageIO -framework CoreMedia -framework CoreVideo
//   -framework VideoToolbox -framework QuartzCore -framework Metal -framework MetalFX portwyn-frame-interpolation.m -o interpolate
// Add --replay temporal|combined|split before the images for warmed pipeline timings.
// Add --motion portwyn-motion.metal before an odd count of 720p images for GPU matching.
#import "portwyn-motion.h"
#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <QuartzCore/QuartzCore.h>
#import <VideoToolbox/VideoToolbox.h>

static void require(BOOL ok, NSString *message) {
    if (!ok) {
        fprintf(stderr, "%s\n", message.UTF8String);
        exit(1);
    }
}

static CVPixelBufferRef buffer(size_t width, size_t height, OSType format) CF_RETURNS_RETAINED {
    NSDictionary *properties = @{
        (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{},
        (__bridge NSString *)kCVPixelBufferMetalCompatibilityKey: @YES
    };
    CVPixelBufferRef pixel = NULL;
    require(CVPixelBufferCreate(NULL, width, height, format,
        (__bridge CFDictionaryRef)properties, &pixel) == kCVReturnSuccess, @"Pixel buffer allocation failed");
    return pixel;
}

static CVPixelBufferRef readImage(const char *path, CGSize *size) CF_RETURNS_RETAINED {
    NSURL *url = [NSURL fileURLWithPath:@(path)];
    CGImageSourceRef src = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
    require(src != NULL, url.path);
    CGImageRef image = CGImageSourceCreateImageAtIndex(src, 0, NULL);
    CFRelease(src);
    require(image != NULL, @"Cannot decode frame");
    size_t w = CGImageGetWidth(image), h = CGImageGetHeight(image);
    if (!size->width) *size = CGSizeMake(w,h);
    require(CGSizeEqualToSize(*size, CGSizeMake(w,h)), @"All frames must have identical dimensions");
    // The processor accepted 1278x718 at setup but failed at submit. Pad without scaling.
    w = (w + 15) & ~(size_t)15;
    h = (h + 15) & ~(size_t)15;
    CVPixelBufferRef dst = buffer(w, h, kCVPixelFormatType_32BGRA);
    require(CVPixelBufferLockBaseAddress(dst, 0) == 0, @"Cannot lock frame");
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(CVPixelBufferGetBaseAddress(dst), w, h, 8,
        CVPixelBufferGetBytesPerRow(dst), space, kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
    require(ctx != NULL, @"Cannot create BGRA context");
    CGContextClearRect(ctx, CGRectMake(0, 0, w, h));
    CGContextDrawImage(ctx, CGRectMake(0, h-size->height, size->width, size->height), image);
    CGContextRelease(ctx);
    CGColorSpaceRelease(space);
    CGImageRelease(image);
    CVPixelBufferUnlockBaseAddress(dst, 0);
    return dst;
}

// Compare the same RGB samples against holding the previous frame and a 50% dissolve.
static void compare(CVPixelBufferRef *frames, CGSize size) {
    size_t w = size.width, h = size.height;
    uint64_t hold = 0, blend = 0, generated = 0, worse = 0;
    for (int k = 0; k < 4; ++k)
        require(CVPixelBufferLockBaseAddress(frames[k], kCVPixelBufferLock_ReadOnly) == 0, @"Read failed");
    for (size_t y = 0; y < h; ++y) {
        const uint8_t *row[4];
        for (int k = 0; k < 4; ++k)
            row[k] = (uint8_t *)CVPixelBufferGetBaseAddress(frames[k]) + y * CVPixelBufferGetBytesPerRow(frames[k]);
        for (size_t x = 0; x < w * 4; x += 4) {
            int baseline = 0, error = 0;
            for (size_t i = x; i < x + 3; ++i) {
                baseline += abs(row[0][i] - row[1][i]);
                blend += abs((row[0][i] + row[2][i] + 1) / 2 - row[1][i]);
                error += abs(row[3][i] - row[1][i]);
            }
            hold += baseline;
            generated += error;
            worse += error > baseline;
        }
    }
    for (int k = 0; k < 4; ++k)
        CVPixelBufferUnlockBaseAddress(frames[k], kCVPixelBufferLock_ReadOnly);
    double n = (double)w * h;
    printf(",%.4f,%.4f,%.4f,%.2f\n", hold/(3*n), blend/(3*n), generated/(3*n), 100*worse/n);
}

static VTFrameProcessorFrame *frame(CVPixelBufferRef pixel, int index) {
    VTFrameProcessorFrame *result = [[VTFrameProcessorFrame alloc]
        initWithBuffer:pixel presentationTimeStamp:CMTimeMake(index, 60)];
    require(result != nil, @"Invalid frame");
    return result;
}

// Replay the same even-numbered input frames from memory. Include both output
// conversions in the fused path, and both MetalFX dispatches in the split path.
static void replay(int count, const char **paths, NSString *mode) {
    BOOL combined = [mode isEqual:@"combined"];
    BOOL split = [mode isEqual:@"split"];
    require(combined || split || [mode isEqual:@"temporal"], @"Use temporal, combined or split");
    require(count >= 3 && count <= 65 && count % 2, @"Expected 3 to 65 consecutive images, odd count");
    CGSize size = CGSizeZero;
    CVPixelBufferRef images[33];
    for (int i=0; i<count; i+=2) images[i/2] = readImage(paths[i], &size);
    size_t w = CVPixelBufferGetWidth(images[0]), h = CVPixelBufferGetHeight(images[0]);
    size_t scale = combined ? 2 : 1;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
    if (@available(macOS 27.0, *)) {
        NSInteger pixels = [VTLowLatencyFrameInterpolationConfiguration maximumPixelCountForSpatialScaleFactor:scale];
        NSInteger side = [VTLowLatencyFrameInterpolationConfiguration maximumDimensionForSpatialScaleFactor:scale];
        require(pixels > 0 && side > 0 && w*h <= (size_t)pixels && MAX(w,h) <= (size_t)side,
            [NSString stringWithFormat:@"Padded %zux%zu exceeds %zux input limits (%ld pixels, %ld per side)",
                w,h,scale,(long)pixels,(long)side]);
    }
#endif
    OSType bgra = kCVPixelFormatType_32BGRA, yuv = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    CVPixelBufferRef prev = buffer(w,h,yuv), next = buffer(w,h,yuv);
    CVPixelBufferRef mid = buffer(w*scale,h*scale,yuv), rgb = buffer(w*scale,h*scale,bgra);
    CVPixelBufferRef real = combined ? buffer(w*2,h*2,yuv) : NULL;
    CVPixelBufferRef full = combined ? buffer(w*2,h*2,bgra) : NULL;
    VTPixelTransferSessionRef transfer = NULL;
    require(VTPixelTransferSessionCreate(NULL,&transfer)==noErr, @"Cannot create transfer session");
    VTLowLatencyFrameInterpolationConfiguration *config = combined
        ? [[VTLowLatencyFrameInterpolationConfiguration alloc] initWithFrameWidth:w frameHeight:h spatialScaleFactor:2]
        : [[VTLowLatencyFrameInterpolationConfiguration alloc] initWithFrameWidth:w frameHeight:h numberOfInterpolatedFrames:1];
    require([config.frameSupportedPixelFormats containsObject:@(yuv)], @"Unsupported configuration");
    VTFrameProcessor *processor = [VTFrameProcessor new];
    NSError *error = nil;
    if (![processor startSessionWithConfiguration:config error:&error]) require(NO,error.description);
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    id<MTLCommandQueue> queue = [device newCommandQueue];
    id<MTLFXSpatialScaler> scaler = nil;
    id<MTLTexture> inputs[33], midTexture, outputs[2];
    if (split) {
        MTLFXSpatialScalerDescriptor *desc = [MTLFXSpatialScalerDescriptor new];
        desc.inputWidth = w; desc.inputHeight = h;
        desc.outputWidth = 2*w; desc.outputHeight = 2*h;
        desc.colorTextureFormat = desc.outputTextureFormat = MTLPixelFormatBGRA8Unorm;
        desc.colorProcessingMode = MTLFXSpatialScalerColorProcessingModePerceptual;
        scaler = [desc newSpatialScalerWithDevice:device];
        require(scaler != nil, @"MetalFX Spatial unavailable");
        MTLTextureDescriptor *t = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:desc.colorTextureFormat
            width:w height:h mipmapped:NO];
        t.usage = scaler.colorTextureUsage | MTLTextureUsageShaderRead;
        t.storageMode = MTLStorageModeShared;
        for (int i=0; i<count; i+=2) {
            inputs[i/2] = [device newTextureWithDescriptor:t iosurface:CVPixelBufferGetIOSurface(images[i/2]) plane:0];
            require(inputs[i/2] != nil, @"Cannot wrap input");
        }
        midTexture = [device newTextureWithDescriptor:t iosurface:CVPixelBufferGetIOSurface(rgb) plane:0];
        require(midTexture != nil, @"Cannot wrap midpoint");
        t.width = 2*w; t.height = 2*h;
        t.usage = scaler.outputTextureUsage | MTLTextureUsageShaderRead;
        t.storageMode = MTLStorageModePrivate;
        for (int i=0; i<2; i++) {
            outputs[i] = [device newTextureWithDescriptor:t];
            require(outputs[i] != nil, @"Cannot allocate output");
        }
    }
    printf("mode,step,input_ms,generate_ms,output_ms,scale_ms,total_ms\n");
    require(!VTPixelTransferSessionTransferImage(transfer,images[0],prev), @"Initial conversion failed");
    int last = count/2;
    for (int i=1; i<=132; i++) @autoreleasepool {
        int k = i%(last*2);
        if (k>last) k = last*2-k;
        double a = CACurrentMediaTime();
        require(!VTPixelTransferSessionTransferImage(transfer,images[k],next), @"Input conversion failed");
        double b = CACurrentMediaTime();
        VTFrameProcessorFrame *middle = frame(mid,2*i-1);
        NSArray *dest = combined ? @[middle,frame(real,2*i)] : @[middle];
        VTLowLatencyFrameInterpolationParameters *params = [[VTLowLatencyFrameInterpolationParameters alloc]
            initWithSourceFrame:frame(next,2*i) previousFrame:frame(prev,2*i-2)
            interpolationPhase:@[@0.5] destinationFrames:dest];
        require(params != nil, @"Invalid parameters");
        if (![processor processWithParameters:params error:&error]) require(NO,error.description);
        double c = CACurrentMediaTime();
        require(!VTPixelTransferSessionTransferImage(transfer,mid,rgb), @"Midpoint conversion failed");
        if (combined) require(!VTPixelTransferSessionTransferImage(transfer,real,full), @"Real conversion failed");
        double d = CACurrentMediaTime();
        if (split) {
            id<MTLCommandBuffer> cmd = [queue commandBuffer];
            for (int j=0; j<2; j++) {
                scaler.colorTexture = j ? inputs[k] : midTexture;
                scaler.outputTexture = outputs[j];
                [scaler encodeToCommandBuffer:cmd];
            }
            [cmd commit];
            [cmd waitUntilCompleted];
            require(cmd.status == MTLCommandBufferStatusCompleted, @"MetalFX command failed");
        }
        double e = CACurrentMediaTime();
        if (i>12) printf("%s,%d,%.4f,%.4f,%.4f,%.4f,%.4f\n",mode.UTF8String,i-12,
            1000*(b-a),1000*(c-b),1000*(d-c),1000*(e-d),1000*(e-a));
        CVPixelBufferRef swap = next;
        next = prev;
        prev = swap;
    }
    [processor endSession];
    VTPixelTransferSessionInvalidate(transfer);
    CFRelease(transfer);
    for (int i=0; i<=last; i++) CVPixelBufferRelease(images[i]);
    CVPixelBufferRelease(prev);
    CVPixelBufferRelease(next);
    CVPixelBufferRelease(mid);
    CVPixelBufferRelease(rgb);
    if (combined) {
        CVPixelBufferRelease(real);
        CVPixelBufferRelease(full);
    }
}

static double gpuTime(id<MTLCommandBuffer> cmd) {
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) require(NO,cmd.error.description ?: @"Metal command failed");
    return (cmd.GPUEndTime-cmd.GPUStartTime)*1000;
}

// Isolate the cost of matching from mip generation and readback. The middle
// input goes to the scorer only. It is never bound to either compute kernel.
static void compareMotion(int argc,const char **argv) {
    require(argc >= 5 && argc % 2, @"Expected portwyn-motion.metal and an odd count of at least three 720p images");
    id<MTLDevice> dev=MTLCreateSystemDefaultDevice();
    id<MTLCommandQueue> q=[dev newCommandQueue];
    require(setupFlow(dev,[NSString stringWithContentsOfFile:@(argv[1]) encoding:NSUTF8StringEncoding error:NULL]),@"Shader failed");
    id<MTLTexture> im[2];
    for(int k=0;k<2;k++) im[k]=newImage(dev,1280,720,MTLPixelFormatBGRA8Unorm,4,MTLTextureUsageShaderRead);
    require(q && im[0] && im[1], @"Cannot allocate Metal inputs");
    MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:1280 height:720 mipmapped:NO];
    td.storageMode=MTLStorageModeShared;
    CGSize size=CGSizeZero;
    printf("step,upload_ms,compute_ms,output_ms,hold_mae,blend_mae,generated_mae,worse_than_hold_pct\n");
    for(int i=2;i+2<argc;i+=2) @autoreleasepool {
        CVPixelBufferRef pics[4];
        for(int j=0;j<3;j++) pics[j]=readImage(argv[i+j],&size);
        require(CVPixelBufferGetWidth(pics[0]) == 1280 && CVPixelBufferGetHeight(pics[0]) == 720,
                @"Expected 1280x720 inputs after padding");
        pics[3]=buffer(1280,720,kCVPixelFormatType_32BGRA);
        id<MTLCommandBuffer> cmd=[q commandBuffer];
        id<MTLBlitCommandEncoder> blit=[cmd blitCommandEncoder];
        for(int j=0;j<2;j++) {
            id<MTLTexture> base=[dev newTextureWithDescriptor:td iosurface:CVPixelBufferGetIOSurface(pics[2*j]) plane:0];
            require(base!=nil,@"Expected padded 1280x720");
            [blit copyFromTexture:base toTexture:im[j]];
            [blit generateMipmapsForTexture:im[j]];
        }
        [blit endEncoding];
        double upload=gpuTime(cmd);
        cmd=[q commandBuffer];
        computeMidpoint(cmd,im[0],im[1]);
        double work=gpuTime(cmd);
        cmd=[q commandBuffer];
        blit=[cmd blitCommandEncoder];
        id<MTLTexture> result=[dev newTextureWithDescriptor:td iosurface:CVPixelBufferGetIOSurface(pics[3]) plane:0];
        require(result != nil, @"Cannot wrap result");
        [blit copyFromTexture:synthesized toTexture:result];
        [blit endEncoding];
        printf("%d,%.4f,%.4f,%.4f",i-1,upload,work,gpuTime(cmd));
        compare(pics,size);
        for(int j=0;j<4;j++) CVPixelBufferRelease(pics[j]);
    }
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc >= 2 && !strcmp(argv[1],"--motion")) {
            compareMotion(argc-1,argv+1);
            return 0;
        }
        if (argc >= 3 && !strcmp(argv[1],"--replay")) {
            replay(argc-3,argv+3,@(argv[2]));
            return 0;
        }
        require(argc >= 4 && argc % 2 == 0, @"Usage: interpolate frame0 frame1 frame2 [frame3 frame4 ...]");
        require(VTLowLatencyFrameInterpolationConfiguration.isSupported, @"Low latency interpolation unavailable");
        CGSize size = CGSizeZero;
        CVPixelBufferRef rgb[4] = {readImage(argv[1], &size)};
        size_t w = CVPixelBufferGetWidth(rgb[0]), h = CVPixelBufferGetHeight(rgb[0]);
        rgb[3] = buffer(w, h, kCVPixelFormatType_32BGRA);
        VTLowLatencyFrameInterpolationConfiguration *config = [[VTLowLatencyFrameInterpolationConfiguration alloc]
            initWithFrameWidth:w frameHeight:h numberOfInterpolatedFrames:1];
        OSType format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        require([config.frameSupportedPixelFormats containsObject:@(format)], @"Unsupported size or pixel format");
        VTFrameProcessor *processor = [VTFrameProcessor new];
        NSError *error = nil;
        double before = CACurrentMediaTime();
        if (![processor startSessionWithConfiguration:config error:&error]) require(NO, error.description);
        fprintf(stderr, "%zux%zu session setup %.3f ms\n", w, h, (CACurrentMediaTime()-before)*1000);
        VTPixelTransferSessionRef transfer = NULL;
        require(VTPixelTransferSessionCreate(NULL, &transfer) == noErr, @"Transfer session failed");
        CVPixelBufferRef prev = buffer(w,h,format), next = buffer(w,h,format), out = buffer(w,h,format);
        require(VTPixelTransferSessionTransferImage(transfer, rgb[0], prev) == noErr, @"Initial conversion failed");
        puts("midpoint,to420_ms,interpolate_ms,toBGRA_ms,total_ms,hold_mae,blend_mae,generated_mae,worse_than_hold_pct");
        for (int i = 1; i < argc - 2; i += 2) @autoreleasepool {
            for (int k = 1; k <= 2; ++k) rgb[k] = readImage(argv[i+k], &size);
            double a = CACurrentMediaTime();
            require(VTPixelTransferSessionTransferImage(transfer, rgb[2], next) == noErr, @"Input conversion failed");
            double b = CACurrentMediaTime();
            VTLowLatencyFrameInterpolationParameters *params = [[VTLowLatencyFrameInterpolationParameters alloc]
                initWithSourceFrame:frame(next,i+1) previousFrame:frame(prev,i-1)
                interpolationPhase:@[@0.5] destinationFrames:@[frame(out,i)]];
            require(params != nil, @"Invalid interpolation parameters");
            if (![processor processWithParameters:params error:&error]) require(NO, error.description);
            double c = CACurrentMediaTime();
            require(VTPixelTransferSessionTransferImage(transfer, out, rgb[3]) == noErr, @"Output conversion failed");
            double d = CACurrentMediaTime();
            printf("%d,%.3f,%.3f,%.3f,%.3f", i,(b-a)*1000,(c-b)*1000,(d-c)*1000,(d-a)*1000);
            compare(rgb, size);
            CVPixelBufferRelease(rgb[0]);
            CVPixelBufferRelease(rgb[1]);
            rgb[0] = rgb[2];
            CVPixelBufferRef swap = next;
            next = prev;
            prev = swap;
        }
        [processor endSession];
        VTPixelTransferSessionInvalidate(transfer);
        CFRelease(transfer);
        CVPixelBufferRelease(prev);
        CVPixelBufferRelease(next);
        CVPixelBufferRelease(out);
        CVPixelBufferRelease(rgb[0]);
        CVPixelBufferRelease(rgb[3]);
    }
    return 0;
}
