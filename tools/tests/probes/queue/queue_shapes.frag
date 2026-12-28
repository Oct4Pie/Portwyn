#version 450
layout(push_constant) uniform Params { uint seed; };
layout(location=0) out uint color;
void main() {
    uint x = seed + uint(gl_FragCoord.x) + 64u * uint(gl_FragCoord.y);
    color = (x ^ (x >> 13)) * 1664525u + 1013904223u;
}
