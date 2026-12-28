#version 460
layout(location = 0) in int index;  // from a vertex buffer
layout(location = 0) flat out int number;
void main() {
    number = index == gl_VertexIndex ? index : 1000 + index;
    gl_Position = vec4(0, 0, 0, 1);
}
