#include <metal_stdlib>
using namespace metal;

constexpr sampler pixels(coord::pixel, address::clamp_to_edge, filter::linear);
constexpr sampler uv(coord::normalized, address::clamp_to_edge, filter::linear);

half difference(half3 a, half3 b) {
    return dot(abs(a - b), half3(.25h, .5h, .25h));
}

// Vectors give half the displacement around a midpoint, in mip pixels.
// Padded tiles at the right and bottom never change the field's scale.
kernel void estimate(texture2d<half> a [[texture(0)]], texture2d<half> b [[texture(1)]],
                     texture2d<half> coarse [[texture(2)]],
                     texture2d<half, access::write> field [[texture(3)]],
                     constant uint &mip [[buffer(0)]], uint2 id [[thread_position_in_grid]]) {
    float2 size(a.get_width(mip), a.get_height(mip));
    float2 center = float2(id) * 8 + 4;
    float2 prior = mip == 3 ? float2(0) : float2(coarse.sample(pixels, center / 16).xy) * 2;
    float2 best = prior;
    float cost = 100;
    int radius = mip >= 2 ? 2 : 1;
    for (int y = -radius; y <= radius; ++y) {
        for (int x = -radius; x <= radius; ++x) {
            float2 offset = float2(x, y) * (mip ? 1.f : .5f);
            float2 v = prior + offset;
            half error = 0;
            for (int j = -2; j <= 2; j += 2) {
                for (int i = -2; i <= 2; i += 2) {
                    float2 p = center + float2(i, j);
                    error += difference(a.sample(uv, (p - v) / size, level(mip)).rgb,
                                        b.sample(uv, (p + v) / size, level(mip)).rgb);
                }
            }
            // Let a pan establish motion at the coarsest scale. Once
            // established, prefer a coherent field over tiny corrections.
            float score = float(error) + (mip == 3 ? .015f : .065f) * dot(offset, offset);
            if (score < cost) {
                cost = score;
                best = v;
            }
        }
    }
    field.write(half4(half2(best), 0, 0), id);
}

// A single group checks agreement after motion compensation. Keep the
// previous real image across a cut, without a CPU readback.
kernel void scene(texture2d<half> a [[texture(0)]], texture2d<half> b [[texture(1)]],
                  texture2d<half> field [[texture(2)]],
                  texture2d<half, access::write> cut [[texture(3)]],
                  uint tid [[thread_index_in_threadgroup]]) {
    threadgroup float errors[128];
    float2 p = (float2(tid % 16, tid / 16) + .5f) / float2(16, 8);
    float2 size(a.get_width(), a.get_height());
    float2 v = float2(field.sample(pixels, p * size / 8).xy) / size;
    errors[tid] = difference(a.sample(uv, p - v, level(3)).rgb,
                             b.sample(uv, p + v, level(3)).rgb);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint stride = 64; stride; stride >>= 1) {
        if (tid < stride) errors[tid] += errors[tid + stride];
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    if (tid == 0) cut.write(half4(errors[0] > 128 * .13f ? 1.h : 0.h), uint2(0));
}

kernel void interpolate(texture2d<half> a [[texture(0)]], texture2d<half> b [[texture(1)]],
                        texture2d<half> field [[texture(2)]],
                        texture2d<half, access::write> image [[texture(3)]],
                        texture2d<half, access::read> cut [[texture(4)]],
                        constant float &phase [[buffer(0)]], uint2 id [[thread_position_in_grid]]) {
    half4 old = a.read(id);
    if (cut.read(uint2(0)).r > 0.h) {
        image.write(old, id);
        return;
    }
    half4 current = b.read(id);
    float2 p = float2(id) + .5f;
    float2 v = float2(field.sample(pixels, p / 8).xy);
    if (phase != .5f)
        v = float2(field.sample(pixels, (p + (1 - 2 * phase) * v) / 8).xy);
    half4 left = a.sample(pixels, p - 2 * phase * v);
    half4 right = b.sample(pixels, p + 2 * (1 - phase) * v);
    // Switching individual pixels back to the unwarped image punches
    // holes in thin features crossing a uniform background. Favor one
    // aligned endpoint gradually when the projections disagree.
    half mismatch = difference(left.rgb, right.rgb);
    half weight = mix(half(phase), phase <= .5f ? 0.h : 1.h,
                      smoothstep(.035h, .16h, mismatch));
    half4 out = mix(left, right, weight);
    // Require agreement in the neighborhood as well as at the pixel.
    // Matching sky at both endpoints alone doesn't mean this is UI.
    if (all(abs(old.rgb - current.rgb) < .008h)) {
        float2 pos = p / float2(a.get_width(), a.get_height());
        half3 patchA = a.sample(uv, pos, level(2)).rgb;
        half3 patchB = b.sample(uv, pos, level(2)).rgb;
        if (all(abs(patchA - patchB) < .008h)) out = old;
    }
    image.write(out, id);
}

// Home only has color. Expand the midpoint field to current-to-previous
// pixel displacements. Constant depth makes this a color-only comparison.
kernel void estimatedInputs(texture2d<half> field [[texture(0)]],
                            texture2d<half, access::write> vectors [[texture(1)]],
                            texture2d<float, access::write> depth [[texture(2)]],
                            uint2 id [[thread_position_in_grid]]) {
    float2 p = float2(id) + .5f;
    float2 v = float2(field.sample(pixels, p / 8).xy);
    half2 previous = field.sample(pixels, (p - v) / 8).xy * -2.h;
    vectors.write(half4(previous, 0, 0), id);
    depth.write(float4(.5f), id);
}

kernel void resolveEstimated(texture2d<half, access::read> old [[texture(0)]],
                             texture2d<half, access::read> midpoint [[texture(1)]],
                             texture2d<half, access::read> cut [[texture(2)]],
                             texture2d<half, access::write> output [[texture(3)]],
                             uint2 id [[thread_position_in_grid]]) {
    output.write(cut.read(uint2(0)).r > 0.h ? old.read(id) : midpoint.read(id), id);
}
