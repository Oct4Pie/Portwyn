#version 450
layout(location=0) out uint vertex;
layout(location=1) out uint instance;
void main() {
    vertex = gl_VertexIndex;
    instance = gl_InstanceIndex;
    gl_Position = vec4(float(gl_VertexIndex % 3) * .1, 0, 0, 1);
}
