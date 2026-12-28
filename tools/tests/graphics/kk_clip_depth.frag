#version 460
layout(location = 0) out vec4 color;
void main() { color = vec4(gl_FragCoord.z, 1, 0, 1); }
