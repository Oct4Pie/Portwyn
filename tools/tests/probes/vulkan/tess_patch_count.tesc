#version 450
layout(vertices=3) out;
layout(set=0, binding=0, std430) buffer Counts { uint patches[255]; uint stray; uint inputs[3][256]; } counts;
layout(location=0) in uint vertex[];
layout(location=1) in uint instance[];
void main() {
    gl_out[gl_InvocationID].gl_Position = gl_in[gl_InvocationID].gl_Position;
    // Every control point reads one vertex of one instance, numbered from 3.
    uint row = instance[gl_InvocationID] - 3;
    if (row < 3 && vertex[gl_InvocationID] < 256)
        atomicAdd(counts.inputs[row][vertex[gl_InvocationID]], 1);
    else
        atomicAdd(counts.stray, 1);
    barrier();
    if (gl_InvocationID == 0) {
        atomicAdd(counts.patches[gl_PrimitiveID], 1);
        // Cull rasterization, but TCS must still execute exactly once per patch.
        gl_TessLevelOuter[0] = 0;
        gl_TessLevelOuter[1] = gl_TessLevelOuter[2] = 1;
        gl_TessLevelInner[0] = 1;
    }
}
