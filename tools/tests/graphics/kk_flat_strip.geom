#version 460
/* OUTPUT is triangle_strip or line_strip. Each vertex has its own flat number. */
layout(constant_id = 0) const int KIND = 0;
layout(points) in;
layout(OUTPUT, max_vertices = 6) out;
layout(location = 0) flat out int id;
layout(location = 1) out vec2 at;
void main() {
    int count = KIND == 2 ? 6 + int(gl_in[0].gl_Position.x) : 6;
    for (int i = 0; i < count; i++) {
        id = i;
        at = vec2(i, LINES == 1 ? 0 : i & 1);
        gl_Position = vec4((at.x - 2.5) / 2.75, LINES == 1 ? 0.1 : at.y * 1.8 - 0.9, 0, 1);
        EmitVertex();
        if (KIND == 1 && i == 2) EndPrimitive();
    }
}
