#version 450
layout(triangles) in;
layout(triangle_strip, max_vertices = 3) out;
void main()
{
    for (int i = 0; i < 3; i++) {
#ifdef TEST_VIEWPORT
        gl_ViewportIndex = TEST_VIEWPORT;
#endif
        gl_Position = gl_in[i].gl_Position;
        EmitVertex();
    }
}
