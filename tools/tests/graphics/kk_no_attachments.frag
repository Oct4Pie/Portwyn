#version 450
layout(set = 0, binding = 0) buffer Count { uint count[]; };
/* Pixels 2048 apart share a counter but add different amounts. */
void main() {
    uvec2 p = uvec2(gl_FragCoord.xy);
    atomicAdd(count[(p.y & 2047u) << 11 | (p.x & 2047u)],
              1u + 16u * (p.x >> 11) + 256u * (p.y >> 11) + 4096u * gl_Layer +
              0x10000u * gl_SampleMaskIn[0]);
}
