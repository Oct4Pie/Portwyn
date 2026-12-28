#include <metal_stdlib>
using namespace metal;

// Home has neither camera depth nor game motion. Use the same flat
// projection as the MetalFX comparison and AMD's measured block motion.
kernel void estimatedGameInputs(texture2d<int, access::read> flow [[texture(0)]],
    texture2d<float, access::write> depth [[texture(1)]],
    texture2d<float, access::write> motion [[texture(2)]],
    texture2d<uint, access::write> previousDepth [[texture(3)]],
    texture2d<uint, access::write> midDepth [[texture(4)]],
    texture2d<uint, access::write> gameX [[texture(5)]],
    texture2d<uint, access::write> gameY [[texture(6)]],
    texture2d<uint, access::write> flowX [[texture(7)]],
    texture2d<uint, access::write> flowY [[texture(8)]],
    texture2d<float, access::write> distortion [[texture(9)]],
    uint2 p [[thread_position_in_grid]]) {
    if (p.x >= depth.get_width() || p.y >= depth.get_height()) return;
    depth.write(float4(0.5f), p);
    motion.write(float4(float2(flow.read(p / 8).xy), 0, 0), p);
    previousDepth.write(uint4(as_type<uint>(1.f)), p);
    midDepth.write(uint4(as_type<uint>(1.f)), p);
    gameX.write(uint4(0), p);
    gameY.write(uint4(0), p);
    if (p.x < flowX.get_width() && p.y < flowX.get_height()) {
        flowX.write(uint4(0), p);
        flowY.write(uint4(0), p);
    }
    if (all(p == 0)) distortion.write(float4(0), p);
}

kernel void clearSceneHistory(texture2d<uint, access::write> histogram [[texture(0)]],
    texture2d<float, access::write> previous [[texture(1)]],
    texture2d<uint, access::write> scratch [[texture(2)]],
    texture2d<uint, access::write> scene [[texture(3)]],
    uint2 p [[thread_position_in_grid]]) {
    histogram.write(uint4(0), p);
    previous.write(float4(0), p);
    if (p.x < 3) {
        scratch.write(uint4(0), p);
        scene.write(uint4(0), p);
    }
}

kernel void resolveFidelityFX(texture2d<float, access::read> interpolated [[texture(0)]],
    texture2d<uint, access::read> scene [[texture(1)]],
    texture2d<float, access::read> previous [[texture(2)]],
    texture2d<float, access::write> target [[texture(3)]],
    uint2 p [[thread_position_in_grid]]) {
    if (p.x >= target.get_width() || p.y >= target.get_height()) return;
    bool cut = (scene.read(uint2(1,0)).x & 1u) != 0;
    // The inpaint pass can leave zero in alpha. Home presents an opaque
    // desktop, so only RGB belongs to the interpolated image.
    target.write(cut ? previous.read(p) : float4(interpolated.read(p).rgb, 1.f), p);
}
