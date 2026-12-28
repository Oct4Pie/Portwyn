#version 450
#extension GL_GOOGLE_include_directive : require
#define IO in
#include "moltenvk_geometry_outputs.glsl"
#if TEST_CASE == 4
in float gl_ClipDistance[3];
#endif
layout(location = 0) out vec4 result;
void main() { result = READ; }
