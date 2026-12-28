#version 450
/* A full-screen triangle, or nothing when hidden. */
layout(push_constant) uniform Push { float hidden; };
#ifdef CAPTURE
layout(location = 0, xfb_buffer = 0, xfb_offset = 0, xfb_stride = 16) out vec4 captured;
#endif
void main() {
    vec2 p = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2) * 2.0 - 1.0;
    gl_Position = vec4(p + vec2(hidden * 8.0), 0.5, 1);
#ifdef CAPTURE
    captured = gl_Position;
#endif
}
