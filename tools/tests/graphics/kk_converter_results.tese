#version 460
/* DOMAIN is quads or triangles. CELLS puts 64 quads or 128 triangles side by side. */
layout(DOMAIN) in;
void main() {
#ifdef CELLS
    int cell = gl_PrimitiveID;
    vec2 p = gl_TessCoord.xy;
    if (TRIANGLES == 1) {
        if ((cell & 1) == 1) p = 1 - p;
        cell /= 2;
    }
    gl_Position = vec4((p + vec2(cell % 8, cell / 8)) / 4 - 1, 0, 1);
#else
    gl_Position = vec4(gl_TessCoord.xy, 0, 1);
#endif
}
