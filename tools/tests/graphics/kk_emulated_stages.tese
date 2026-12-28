#version 460
layout(quads) in;
void main() {
    gl_Position =
        vec4((gl_in[0].gl_Position.x + gl_TessCoord.x) / 8 - 1, gl_TessCoord.y * 2 - 1, 0, 1);
}
