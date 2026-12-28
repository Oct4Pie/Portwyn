#version 460
layout(location = 0) flat out int index;
void main() {
    index = gl_VertexIndex;
    gl_Position = vec4(gl_VertexIndex, 0, 0, 1);
}
