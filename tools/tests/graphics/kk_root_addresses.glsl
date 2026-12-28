#version 460
#extension GL_EXT_buffer_reference : require
#extension GL_EXT_buffer_reference_uvec2 : require
#extension GL_EXT_shader_explicit_arithmetic_types_int64 : require
#extension GL_EXT_shader_8bit_storage : require
#extension GL_EXT_scalar_block_layout : require
// Reads through addresses in the push constants, in every form the driver tells apart.
layout(buffer_reference, std430, buffer_reference_align = 4) readonly buffer Words { uint w[]; };
layout(buffer_reference, std430, buffer_reference_align = 16) readonly buffer Rows { uvec4 r[]; };
layout(buffer_reference, scalar, buffer_reference_align = 1) readonly buffer Bytes { uint8_t b[]; };
layout(push_constant) uniform Push {  // the driver keeps the first 16 pairs of words as root addresses
    uvec2 a[14];
    Bytes b;  // may be odd
    Rows c;
    Words late;  // not one of them
    uint index;
    int back;
} p;
#ifdef SETS
layout(set = SETS, binding = 0) readonly buffer Table { uint t[]; } table;
#endif

uint gather(uint first) {
    uint sum = Words(p.a[first]).w[3];                      // constant offset
    sum += 3 * Words(p.a[first + 2]).w[p.index];            // index, not negative
    sum += 5 * Words(p.a[first + 4]).w[p.back];             // may be negative
    for (uint i = 0; i < (p.index & 3u) + 1; i++) sum += 7 * Words(p.a[first + 6]).w[i * 4 + 1];
    sum += 11 * uint(p.b.b[2]) + 43 * uint(p.b.b[p.index & 15u]);
    uvec4 row = p.c.r[p.index & 7u];
    sum += row.x + 13 * row.y + 17 * row.z + 19 * row.w;
    sum += 37 * Words(packUint2x32(p.a[first + 3]) + int64_t(p.back * 4)).w[0];  // sign-extended
    sum += 41 * Words(packUint2x32(p.a[first + 5]) + uint64_t(p.index * 4)).w[0];
    sum += 23 * p.late.w[2] + 29 * Words(p.a[first + 1]).w[40];
#ifdef SETS
    sum += 31 * table.t[first];
#endif
    return sum;
}

#if defined(VERT)
layout(location = 0) flat out uint value;
void main() {
    vec2 corner = vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1);  // one pixel of 32x32 per draw
    gl_Position = vec4((vec2(gl_InstanceIndex & 31, gl_InstanceIndex >> 5) + corner) / 16 - 1, 0, 1);
    value = gather(0);
}
#elif defined(FRAG)
layout(location = 0) flat in uint value;
layout(location = 0) out uvec2 color;
void main() { color = uvec2(value, gather(7)); }
#else
layout(local_size_x = 1) in;
layout(buffer_reference, std430, buffer_reference_align = 8) buffer Out { uvec2 o[]; };
void main() { Out(p.a[13]).o[0] = uvec2(gather(0), gather(5)); }
#endif
