#version 460
layout(constant_id = 0) const int POINTS = 1;
layout(vertices = 1) out;
void main() {
    gl_out[gl_InvocationID].gl_Position = gl_in[POINTS - 1].gl_Position;
    gl_TessLevelOuter = float[](1, 1, 1, 1);
    gl_TessLevelInner = float[](1, 1);
}
