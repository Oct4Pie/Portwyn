#version 460
#ifdef QUADS
/* What Zink draws OpenGL quads with. Red says that the right corner gave the colour. */
layout(constant_id = 0) const int LAST = 0;
layout(lines_adjacency) in;
layout(triangle_strip, max_vertices = 6) out;
layout(location = 0) flat out vec4 color;
layout(location = 1) out vec4 shade;
void main() {
    const int corners[2][6] = {{0, 1, 2, 0, 2, 3}, {0, 1, 3, 1, 2, 3}};
    for (int i = 0; i < 6; i++) {
        int corner = corners[LAST][i];
        vec2 p = vec2(corner == 1 || corner == 2, corner > 1);
        gl_Position = vec4(p.x + gl_PrimitiveIDIn - 1, p.y * 2 - 1, 0, 1);
        color = vec4(corner == LAST * 3, gl_PrimitiveIDIn, 0, 1);
        shade = vec4(p, 0, 1);
        EmitVertex();
        if (i == 2) EndPrimitive();
    }
}
#elif defined(VERTICES)
/* Draws its input. The vertices it doesn't write still count for the hardware. */
#ifndef LAYERS
#define LAYERS 1
#endif
layout(triangles, invocations = LAYERS) in;
layout(triangle_strip, max_vertices = VERTICES) out;
layout(location = 0) flat out vec4 color;
void main() {
    int count = gl_PrimitiveIDIn < 1000 ? 3 : VERTICES;
    for (int i = 0; i < count; i++) {
        gl_Position = gl_in[i % 3].gl_Position;
        color = vec4(1);
#if LAYERS > 1
        gl_Layer = gl_InvocationID;
#endif
        EmitVertex();
    }
}
#else
/* The first invocation covers the image and the others add a mark to it. The cell
 * of the mark and the colour are those of the primitive. */
layout(triangles, invocations = 3) in;
layout(triangle_strip, max_vertices = 4) out;
layout(location = 0) flat out vec4 color;
void main() {
    vec2 middle = (gl_in[0].gl_Position.xy + gl_in[1].gl_Position.xy + gl_in[2].gl_Position.xy) / 3;
    vec2 cell = floor(middle * vec2(8, 4));
    vec2 low = gl_InvocationID == 0 ? vec2(0) : (cell + vec2(gl_InvocationID == 1 ? 0 : 0.5, 0)) / vec2(8, 4);
    vec2 size = gl_InvocationID == 0 ? vec2(1) : vec2(0.5, 1) / vec2(8, 4);
    for (int i = 0; i < 4; i++) {
        gl_Position = vec4((low + size * vec2(i & 1, i >> 1)) * 2 - 1, 0, 1);
        color = vec4(cell.x + 8 * cell.y, gl_PrimitiveIDIn, gl_InvocationID, 255) / 255;
        EmitVertex();
    }
}
#endif
