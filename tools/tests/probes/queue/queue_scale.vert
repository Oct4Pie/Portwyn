#version 450
// One triangle covers exactly one pixel center.
void main() {
    uint i = uint(gl_VertexIndex);
    uint pixel = i / 3u;
    vec2 p = vec2(pixel % 320u, pixel / 320u);
    p += vec2(i % 3u == 1u ? 1.5 : 0, i % 3u == 2u ? 1.5 : 0);
    gl_Position = vec4(p * vec2(2.0 / 320, 2.0 / 32) - 1.0, 0, 1);
}
