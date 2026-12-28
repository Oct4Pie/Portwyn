#version 460
layout(constant_id = 0) const int LEVEL = 4;
layout(vertices = 1) out;
void main() {
    gl_out[gl_InvocationID].gl_Position = gl_in[0].gl_Position;
    gl_TessLevelOuter = float[](LEVEL, LEVEL, LEVEL, LEVEL);
    gl_TessLevelInner = float[](LEVEL, LEVEL);
}
