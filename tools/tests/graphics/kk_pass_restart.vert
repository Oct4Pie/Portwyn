#version 460
/* A triangle with 6-pixel sides in cell gl_InstanceIndex of a 4x4 grid of 8x8 cells. */
void main() {
    vec2 corner = vec2(gl_VertexIndex % 3 == 1 ? 6 : 0, gl_VertexIndex % 3 == 2 ? 6 : 0);
    vec2 cell = vec2(gl_InstanceIndex % 4, gl_InstanceIndex / 4) * 8;
    gl_Position = vec4((cell + corner + 1.5) / 16 - 1, 0, 1);
    gl_PointSize = 1;
}
