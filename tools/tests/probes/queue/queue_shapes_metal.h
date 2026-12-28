// SPDX-License-Identifier: MIT
#import <Metal/Metal.h>

// Metal has no equivalent of executing a list array. One encoder per list,
// one command buffer per submission. End each pass before the next one.
struct Backend {
    const char *name = "metal";
#ifdef PROBE_TABLES
    unsigned period{};
#endif
#ifdef PROBE_SCALE
    ScaleState state;
    id<MTLBuffer> indices;
#endif
    unsigned encodersPerBuffer = 1, used = 0;
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    id<MTLCommandQueue> queue = [device newCommandQueue];
    id<MTLComputePipelineState> compute;
    id<MTLRenderPipelineState> graphics[2];
    id<MTLBuffer> output, result;
    id<MTLTexture> target;
    id<MTLCommandBuffer> commands[tiles];
    static constexpr size_t bytes = words * sizeof(uint32_t);

    Backend() {
        @autoreleasepool {
            REQUIRE(device && queue);
#ifdef PROBE_SCALE
            indices = [device newBufferWithLength:indexBytes options:MTLResourceStorageModeShared];
            REQUIRE(indices);
            fillIndices(indices.contents);
#endif
            std::fprintf(stderr, "Metal: %s\n", device.name.UTF8String);
            NSString *source = [NSString stringWithUTF8String:R"msl(
                #include <metal_stdlib>
                using namespace metal;
                struct Params { uint base, seed, rounds; };
                kernel void run(device uint *out [[buffer(0)]], constant Params &p [[buffer(1)]],
                                uint lane [[thread_index_in_threadgroup]]) {
                    uint i = p.base + lane;
                    uint x = p.seed + i;
                    for (uint j = 0; j < p.rounds; ++j)
                        x = (x ^ (x >> 13)) * 1664525u + 1013904223u;
                    out[i] = x;
                }
            )msl"
#ifdef PROBE_SCALE
            R"msl(
                vertex float4 vs(uint i [[vertex_id]]) {
                    uint pixel = i / 3;
                    float2 p = float2(pixel % 320, pixel / 320);
                    p += float2(i % 3 == 1 ? 1.5f : 0.f, i % 3 == 2 ? 1.5f : 0.f);
                    return float4(p * float2(2.f/320, -2.f/32) + float2(-1, 1), 0, 1);
                }
                uint shade(float4 p, uint seed) {
                    uint x = seed + uint(p.x) + 320u * uint(p.y);
            )msl"
#else
            R"msl(
                vertex float4 vs(uint i [[vertex_id]]) {
                    return float4(i == 1 ? 3.f : -1.f, i == 2 ? 3.f : -1.f, 0, 1);
                }
                uint shade(float4 p, uint seed) {
                    uint x = seed + uint(p.x) + 64u * uint(p.y);
            )msl"
#endif
            R"msl(
                    return (x ^ (x >> 13)) * 1664525u + 1013904223u;
                }
                fragment uint ps(float4 p [[position]], constant uint &s [[buffer(0)]]) {
                    return shade(p, s);
                }
                fragment uint alternate(float4 p [[position]], constant uint &s [[buffer(0)]]) {
                    return shade(p, s + 7u);
                }
            )msl"];
            NSError *error = nil;
            id<MTLLibrary> lib = [device newLibraryWithSource:source options:nil error:&error];
            if (!lib) NSLog(@"%@", error);
            REQUIRE(lib);
            compute = [device newComputePipelineStateWithFunction:[lib newFunctionWithName:@"run"] error:&error];
            REQUIRE(compute);
            auto desc = [MTLRenderPipelineDescriptor new];
            desc.vertexFunction = [lib newFunctionWithName:@"vs"];
            desc.colorAttachments[0].pixelFormat = MTLPixelFormatR32Uint;
            for (unsigned i = 0; i < 2; ++i) {
                desc.fragmentFunction = [lib newFunctionWithName:i ? @"alternate" : @"ps"];
                graphics[i] = [device newRenderPipelineStateWithDescriptor:desc error:&error];
                REQUIRE(graphics[i]);
            }
            output = [device newBufferWithLength:bytes options:MTLResourceStorageModePrivate];
            result = [device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
            auto td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Uint
                                 width:lanes height:tiles mipmapped:NO];
            td.storageMode = MTLStorageModePrivate;
            td.usage = MTLTextureUsageRenderTarget;
            target = [device newTextureWithDescriptor:td];
            REQUIRE(output && result && target);
        }
    }
    void reset() { used = 0; }
    id<MTLCommandBuffer> buffer(unsigned i) {
        if (i % encodersPerBuffer == 0) commands[used++] = [queue commandBuffer];
        return commands[used - 1];
    }
    void record(unsigned i, unsigned start, unsigned count, unsigned seed, unsigned rounds, bool last) {
        auto cb = buffer(i);
#ifdef PROBE_CONCURRENT_TABLES
        // Each dispatch writes a disjoint range. The blit stays outside the encoder.
        auto enc = [cb computeCommandEncoderWithDispatchType:MTLDispatchTypeConcurrent];
#else
        auto enc = [cb computeCommandEncoder];
#endif
        [enc setComputePipelineState:compute];
        [enc setBuffer:output offset:0 atIndex:0];
        for (unsigned j = start; j < start + count; ++j) {
#ifdef PROBE_TABLES
            unsigned origin = j - j % period;
            if (origin && j == origin)
                [enc setBufferOffset:origin * lanes * sizeof(uint32_t) atIndex:0];
            uint32_t params[] = {(j - origin) * lanes, seed + origin * lanes, rounds};
#else
            uint32_t params[] = {j * lanes, seed, rounds};
#endif
            [enc setBytes:params length:sizeof(params) atIndex:1];
            [enc dispatchThreadgroups:MTLSizeMake(1,1,1) threadsPerThreadgroup:MTLSizeMake(lanes,1,1)];
        }
        [enc endEncoding];
        if (last) {
            auto copy = [cb blitCommandEncoder];
            [copy copyFromBuffer:output sourceOffset:0 toBuffer:result destinationOffset:0 size:bytes];
            [copy endEncoding];
        }
    }
    void draw(unsigned i, unsigned start, unsigned count, unsigned seed, bool alternate, bool last, unsigned calls) {
        auto cb = buffer(i);
        auto pass = [MTLRenderPassDescriptor renderPassDescriptor];
        auto color = pass.colorAttachments[0];
        color.texture = target;
        color.loadAction = i ? MTLLoadActionLoad : MTLLoadActionDontCare;
        color.storeAction = MTLStoreActionStore;
        auto enc = [cb renderCommandEncoderWithDescriptor:pass];
#ifdef PROBE_SCALE
        (void)start;
        (void)alternate;
        (void)calls;
        MTLViewport v = {0, 0, lanes, tiles, 0, 1};
        [enc setViewport:v];
        state.encode(count, seed,
            [&](unsigned index) { [enc setRenderPipelineState:graphics[index]]; },
            [&](unsigned x) { [enc setFragmentBytes:&x length:sizeof(x) atIndex:0]; },
            [&](unsigned base, unsigned n) {
                [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:n
                     indexType:MTLIndexTypeUInt32 indexBuffer:indices indexBufferOffset:4 * base];
            });
#else
        for (unsigned j = start; j < start + count; ++j) {
            unsigned variant = alternate && (j & 1);
            if (j == start || alternate) [enc setRenderPipelineState:graphics[variant]];
            uint32_t value = seed - 7 * variant;
            [enc setFragmentBytes:&value length:sizeof(value) atIndex:0];
            MTLViewport v = {0, double(j), lanes, double(tiles / calls), 0, 1};
            [enc setViewport:v];
            [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        }
#endif
        [enc endEncoding];
        if (last) {
            auto copy = [cb blitCommandEncoder];
            [copy copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0)
                     sourceSize:MTLSizeMake(lanes,tiles,1) toBuffer:result destinationOffset:0
                     destinationBytesPerRow:lanes*sizeof(uint32_t) destinationBytesPerImage:bytes];
            [copy endEncoding];
        }
    }
    unsigned pending = 0;
    void submit(unsigned i, bool, unsigned count = 1) {
        pending = i / count;
        [commands[pending] commit];
    }
    void wait() { [commands[pending] waitUntilCompleted]; }
    const uint32_t *read() {
        for (unsigned i = 0; i < used; ++i) REQUIRE(commands[i].status == MTLCommandBufferStatusCompleted);
        return static_cast<const uint32_t *>(result.contents);
    }
};
