#version 460
/* A quad whose depth goes from -1 at the left to 1 at the right. */
layout(points) in;
layout(triangle_strip, max_vertices = 4) out;
void main() {
    for (int i = 0; i < 4; i++) {
        float x = (i & 1) * 2 - 1;
        gl_Position = vec4(x, (i & 2) - 1, x, 1) * (i + 1);
        EmitVertex();
    }
}
