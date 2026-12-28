#version 450
/* Fills 32x32 pixels: with 1024 points, or 512 LINES. */
layout(points) in;
#ifdef LINES
layout(line_strip, max_vertices = 1024) out;
#define POINT(i) \
    gl_Position = vec4((i % 32 + i % 2) / 16.0 - 1, (i / 32 + 0.5) / 16.0 - 1, 0, 1); \
    EmitVertex(); \
    if (i % 2 == 1) EndPrimitive();
#else
layout(points, max_vertices = 1024) out;
#define POINT(i) \
    gl_Position = vec4((i % 32 + 0.5) / 16.0 - 1, (i / 32 + 0.5) / 16.0 - 1, 0, 1); \
    gl_PointSize = 1; \
    EmitVertex(); \
    EndPrimitive();
#endif
#define POINTS4(i) POINT((i)) POINT((i + 1)) POINT((i + 2)) POINT((i + 3))
#define POINTS16(i) POINTS4(i) POINTS4(i + 4) POINTS4(i + 8) POINTS4(i + 12)
#define POINTS64(i) POINTS16(i) POINTS16(i + 16) POINTS16(i + 32) POINTS16(i + 48)
#define POINTS256(i) POINTS64(i) POINTS64(i + 64) POINTS64(i + 128) POINTS64(i + 192)

void main() {
    POINTS256(0)
    POINTS256(256)
    POINTS256(512)
    POINTS256(768)
}
