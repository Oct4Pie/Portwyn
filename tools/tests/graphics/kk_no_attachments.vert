#version 450
#extension GL_ARB_shader_viewport_layer_array : require
layout(push_constant) uniform Push { uint seed; float size; uint viewports; float hidden; };
float value(uint i) {
    i = (i + seed) * 0x9e3779b9u;
    i = (i ^ i >> 15) * 0x85ebca6bu;
    i ^= i >> 13;
    return float(i & 0xffffu) / 65535.0;
}
void main() {
    uint i = gl_InstanceIndex * 64 + gl_VertexIndex * 2;
    gl_Position = vec4(vec2(value(i), value(i + 1)) * 3.0 - 1.5 + hidden * 8.0, 0.5, 1);
    if (hidden < 0.0)
        gl_Position = vec4(vec2(gl_VertexIndex << 1 & 2, gl_VertexIndex & 2) * 2.0 - 1.0, 0.5, 1);
    gl_PointSize = size;
#ifndef PLAIN
    gl_Layer = gl_InstanceIndex & 3;
    gl_ViewportIndex = int(gl_InstanceIndex % viewports);
#endif
}
