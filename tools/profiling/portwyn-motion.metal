#include <metal_stdlib>
using namespace metal;
constexpr sampler bilinear(coord::pixel, address::clamp_to_edge, filter::linear);
constexpr sampler normalizedLinear(coord::normalized, address::clamp_to_edge, filter::linear);

// Search symmetrically around the synthesized position. The vector is the
// displacement over half a frame period, in pixels at the current mip.
kernel void motion(texture2d<half> a [[texture(0)]], texture2d<half> b [[texture(1)]],
                   texture2d<half> coarse [[texture(2)]], texture2d<half, access::write> out [[texture(3)]],
                   constant uint &levelIndex [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {
    float2 dim=float2(a.get_width(levelIndex),a.get_height(levelIndex));
    float2 pos=float2(p)*8+4;
    float2 origin=pos/dim;
    float2 prior=levelIndex==3 ? float2(0) : float2(coarse.sample(normalizedLinear,origin).xy)*2;
    float2 best=prior;
    float cost=1000;
    int radius=levelIndex>=2 ? 2 : 1;
    for(int i=-radius;i<=radius;i++) for(int j=-radius;j<=radius;j++) {
        float2 offset=float2(i,j)*(levelIndex==0 ? .5f : 1.f);
        float2 v=prior+offset;
        half score=0;
        for(int y=-2;y<=2;y+=2) for(int x=-2;x<=2;x+=2) {
            float2 center=pos+float2(x,y);
            half3 s=a.sample(normalizedLinear,(center-v)/dim,level(levelIndex)).rgb;
            half3 t=b.sample(normalizedLinear,(center+v)/dim,level(levelIndex)).rgb;
            score+=dot(abs(s-t),half3(0.25h,0.5h,0.25h));
        }
        float c=float(score)+.065f*dot(offset,offset);
        if(c<cost) { best=v; cost=c; }
    }
    out.write(half4(half2(best),0,0),p);
}

kernel void interpolateFrame(texture2d<half> a [[texture(0)]], texture2d<half> b [[texture(1)]],
                     texture2d<half> flow [[texture(2)]], texture2d<half, access::write> image [[texture(3)]],
                     constant float &phase [[buffer(0)]],
                     uint2 p [[thread_position_in_grid]]) {
    float2 pos=float2(p)+.5f;
    float scale=float(a.get_width())/1280.f;
    float2 v=float2(flow.sample(bilinear,pos*(.125f/scale)).xy)*scale;
    // The field is defined halfway along the trajectory. Look it up there
    // even when synthesizing an earlier or later instant.
    if (phase != .5f)
        v=float2(flow.sample(bilinear,(pos+(1.f-2.f*phase)*v)*(.125f/scale)).xy)*scale;
    half3 s=a.sample(bilinear,pos-(2.f*phase)*v).rgb;
    half3 t=b.sample(bilinear,pos+(2.f-2.f*phase)*v).rgb;
    half3 u=a.read(p).rgb, w=b.read(p).rgb;
    half3 diff=abs(u-w);
    half3 error=abs(s-t);
    if (phase>1.f) {
        // Extrapolate only where the two warped inputs agree. Keep the
        // current image at newly exposed edges and on stationary overlays.
        half mismatch=dot(error,half3(.25h,.5h,.25h));
        half confidence=1.h-smoothstep(.045h,.16h,mismatch);
        if (max(max(diff.r,diff.g),diff.b)<.018h) confidence=0.h;
        image.write(half4(mix(w,t,confidence),1),p);
        return;
    }
    half3 col=mix(s,t,half(phase));
    // Keep static edges still. Where warping disagrees across a cut or
    // disocclusion, fall back to the unwarped samples.
    if (max(max(diff.r,diff.g),diff.b)<.018h) col=u;
    else if (dot(error,half3(.333h))>.16h) col=mix(u,w,half(phase));
    image.write(half4(col,1),p);
}
