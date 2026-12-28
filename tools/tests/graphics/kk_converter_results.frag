#version 460
#ifdef SHADED
layout(location = 0) flat in vec4 color;
layout(location = 1) in vec4 shade;
layout(location = 0) out vec4 result;
void main() { result = vec4(color.rg, shade.r, 1); }
#elif defined(FLAT)
layout(location = 0) flat in vec4 color;
layout(location = 0) out vec4 result;
void main() { result = color; }
#else
layout(location = 0) out vec4 result;
void main() { result = vec4(1, 0.6, 0.2, 0.4); }
#endif
