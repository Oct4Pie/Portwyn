#version 460
/* INPUT is points or triangles; each input vertex fills the cell of its index. */
layout(INPUT) in;
layout(triangle_strip, max_vertices = 12) out;
void main() {
    for (int v = 0; v < gl_in.length(); v++) {
        for (int i = 0; i < 4; i++) {
            gl_Position = vec4((gl_in[v].gl_Position.x + (i & 1)) / 8 - 1, (i & 2) - 1, 0, 1);
            EmitVertex();
        }
        EndPrimitive();
    }
}
