#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>

// One 720p benchmark stream. Keep the textures and pipeline states across pairs.
static id<MTLComputePipelineState> motion, warp;
static id<MTLTexture> vectors[4], synthesized;
static id<MTLTexture> newImage(id<MTLDevice> dev, int w,int h,MTLPixelFormat fmt,int levels,MTLTextureUsage flags) {
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt width:w height:h mipmapped:NO];
    d.storageMode=MTLStorageModePrivate;
    d.usage=flags;
    d.mipmapLevelCount=levels;
    return [dev newTextureWithDescriptor:d];
}
static bool setupFlow(id<MTLDevice> dev, NSString *source) {
    NSError *err=nil;
    if (!source) return false;
    id<MTLLibrary> lib=[dev newLibraryWithSource:source options:nil error:&err];
    if (!lib) { NSLog(@"Shader compilation failed %@",err); return false; }
    motion=[dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"motion"] error:&err];
    warp=[dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"interpolateFrame"] error:&err];
    if (!motion || !warp) { NSLog(@"Pipeline failed %@",err); return false; }
    // One half-displacement vector per 8×8 tile at each of four mip levels.
    for (int i=0;i<4;i++) {
        vectors[i]=newImage(dev,160>>i,(90+(1<<i)-1)>>i,MTLPixelFormatRG16Float,1,MTLTextureUsageShaderRead|MTLTextureUsageShaderWrite);
        if (!vectors[i]) return false;
    }
    synthesized=newImage(dev,1280,720,MTLPixelFormatBGRA8Unorm,1,MTLTextureUsageShaderRead|MTLTextureUsageShaderWrite);
    return synthesized!=nil;
}
// Additional samples of the same pair reuse the vector field. Submit in
// order on one queue and consume synthesized before encoding the next warp.
static void warpPair(id<MTLCommandBuffer> cmd,id<MTLTexture> a,id<MTLTexture> b,
                         float phase, bool reuse, id<MTLTexture> left, id<MTLTexture> right, id<MTLTexture> output) {
    for(int level=reuse?-1:3;level>=-1;level--) {
        id<MTLComputeCommandEncoder> enc=[cmd computeCommandEncoder];
        id<MTLTexture> dst=level<0?output:vectors[level];
        [enc setComputePipelineState:level<0?warp:motion];
        [enc setTexture:level<0?left:a atIndex:0];
        [enc setTexture:level<0?right:b atIndex:1];
        [enc setTexture:level==3?a:vectors[level+1] atIndex:2];
        [enc setTexture:dst atIndex:3];
        if(level>=0) [enc setBytes:&level length:sizeof(level) atIndex:0];
        else [enc setBytes:&phase length:sizeof(phase) atIndex:0];
        [enc dispatchThreads:MTLSizeMake(dst.width,dst.height,1) threadsPerThreadgroup:MTLSizeMake(16,8,1)];
        [enc endEncoding];
    }
}
static inline void computePhase(id<MTLCommandBuffer> cmd,id<MTLTexture> a,id<MTLTexture> b,float phase,bool reuse) {
    warpPair(cmd,a,b,phase,reuse,a,b,synthesized);
}
static inline void computeMidpoint(id<MTLCommandBuffer> cmd,id<MTLTexture> a,id<MTLTexture> b) {
    computePhase(cmd,a,b,.5f,false);
}
