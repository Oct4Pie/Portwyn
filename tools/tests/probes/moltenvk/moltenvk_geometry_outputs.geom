#version 450
#extension GL_GOOGLE_include_directive : require
layout(triangles) in;
layout(triangle_strip, max_vertices = 3) out;
layout(location = 0) in vec4 colour[];
#if TEST_CASE == 4
out gl_PerVertex { vec4 gl_Position; float gl_ClipDistance[3]; };
#endif
#define IO out
#include "moltenvk_geometry_outputs.glsl"

#if TEST_CASE == 5
void emit(int i)
{
    gl_Position = gl_in[i].gl_Position;
    EmitVertex();
}
#elif TEST_CASE == 6
int emit(int i)
{
    gl_Position = gl_in[i].gl_Position;
    v.ba = colour[i].ba;
    EmitVertex();
    return i + 1;
}
#endif

void main()
{
#if TEST_CASE == 6
    v.rg = colour[0].rg;
    for (int i = 0; i < 3;)
        i = emit(i);
#else
    for (int i = 0; i < 3; i++) {
        WRITE(colour[i]);
#if TEST_CASE == 5
        emit(i);
#else
        gl_Position = gl_in[i].gl_Position;
        EmitVertex();
#endif
    }
#endif
    /* Written after the last vertex, so no vertex has it. */
    WRITE(vec4(1.0, 0.0, 0.0, 1.0));
}
