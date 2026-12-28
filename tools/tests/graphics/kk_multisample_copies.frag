#version 450
/* A different value in every sample: DEPTH, UINT or a color. */
layout(push_constant) uniform Push { uint seed, layer; };
#ifdef UINT
layout(location = 0) out uvec4 color;
#else
layout(location = 0) out vec4 color;
#endif

void main() {
    uint v = (uint(gl_FragCoord.x) | uint(gl_FragCoord.y) << 6 | gl_SampleID << 12 | layer << 15 |
              seed << 17) * 2654435761u;
    v &= 0xbfffffffu; /* no NaN as a float */
#if defined(UINT)
    color = uvec4(v, 0, 0, 0);
#elif defined(DEPTH)
    gl_FragDepth = float(v >> 8) / 16777216.0;
    color = vec4(0);
#elif defined(FLOAT)
    color = vec4(uintBitsToFloat(v), 0, 0, 0);
#else
    color = unpackUnorm4x8(v);
#endif
}
