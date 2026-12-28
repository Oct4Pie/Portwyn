/* One interface for each case, declared as an output of the geometry shader and an input of the fragment shader. */
#if TEST_CASE == 0 || TEST_CASE >= 5
layout(location = 0) IO Block { vec2 rg; vec2 ba; } v;
#define WRITE(c) v.rg = c.rg; v.ba = c.ba
#define READ vec4(v.rg, v.ba)
#elif TEST_CASE == 1
layout(location = 0) IO vec2 v[2];
#define WRITE(c) v[0] = c.rg; v[1] = c.ba
#define READ vec4(v[0], v[1])
#elif TEST_CASE == 2
layout(location = 0) IO mat2 v;
#define WRITE(c) v = mat2(c.rg, c.ba)
#define READ vec4(v[0], v[1])
#elif TEST_CASE == 3
layout(location = 0) IO Block { vec2 a[1]; mat2 m; } v;
#define WRITE(c) v.a[0] = c.rg; v.m = mat2(c.ba, c.rg)
#define READ vec4(v.a[0], v.m[0])
#elif TEST_CASE == 4
#define WRITE(c) gl_ClipDistance[0] = c.r; gl_ClipDistance[1] = c.g; gl_ClipDistance[2] = c.b
#define READ vec4(gl_ClipDistance[0], gl_ClipDistance[1], gl_ClipDistance[2], 1.0)
#endif
