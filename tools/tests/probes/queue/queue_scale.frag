#version 450
layout(constant_id=0) const uint offset = 0;
layout(push_constant) uniform Params { uint seed; };
layout(location=0) out uint color;
void main() {
    uint x = seed + uint(gl_FragCoord.x) + 320u * uint(gl_FragCoord.y) + offset;
    color = (x ^ (x >> 13)) * 1664525u + 1013904223u;
}
