#version 460
/* One row of pixels per quad, each with its own depth. */
invariant gl_Position;
void main() {
    uint row = gl_VertexIndex / 6, corner = gl_VertexIndex % 6;
    vec2 at = vec2(corner == 1 || corner == 2 || corner == 4 ? 1 : 0,
                   corner == 2 || corner == 4 || corner == 5 ? 1 : 0);
    vec4 p = vec4(at.x * 2 - 1, (row + at.y) / 32 - 1, 0, 1);
    vec3 v = vec3(row * 0.137 + 0.1, row * 0.0713 + 0.3, row * 0.0317 + 0.7);
    vec3 m = vec3(0.0123, 0.0371, 0.0517);
#ifdef MATRIX
    mat4 view = mat4(1, 0, m.x, 0, 0, 1, m.y, 0, 0, 0, m.z, 0, 0, 0, 0.01, 1);
    p.z = (view * vec4(v, 1)).z;
#else
    precise float z = fma(v.z, m.z, fma(v.y, m.y, v.x * m.x));
    p.z = z;
#endif
    gl_Position = p;
}
