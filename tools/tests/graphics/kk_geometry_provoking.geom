#version 460
#extension GL_EXT_buffer_reference : require
#extension GL_EXT_buffer_reference_uvec2 : require
/* INPUT, OUTPUT, STRIP (vertices a primitive needs), RUNS (invocations) and one of
 * LAYER, CASCADE, VIEWPORT, PRIMITIVE, POSITION_ONLY, ROOT and TIME. Strips of 1 to 7 vertices, written in
 * loops, some without EndPrimitive. Every vertex has its own values. */
#ifndef RUNS
#define RUNS 1
#endif
layout(INPUT, invocations = RUNS) in;
#ifdef TIME
layout(OUTPUT, max_vertices = 4) out;
#else
layout(OUTPUT, max_vertices = 28) out;
#endif
layout(location = 0) flat in int number[];
#ifndef POSITION_ONLY
layout(location = 0) out float smooth_value;
layout(location = 1) flat out float flat_value;
layout(location = 2) out Block {
    flat ivec2 whole[2];
    smooth vec2 more;
} block;
#endif
#ifdef ROOT
layout(buffer_reference, std430, buffer_reference_align = 4) readonly buffer Words { int w[]; };
layout(push_constant) uniform Push {
    uvec2 unused;
    Words words;  // w[i] is i
} push;
#endif
float at(int seed, int range) {
    uint x = uint(seed) * 2654435761u;
    x ^= x >> 15;
    x *= 2246822519u;
    x ^= x >> 13;
    return float(x % uint(range));
}
void vertex(int key, int strip, int i) {
    vec2 p;
    if (STRIP == 2) {
        /* Alternating horizontal and vertical lines through pixel centres. */
        p = vec2(at(key + (i + 1) / 2, 60) + 2.5, at(key + 500 + i / 2, 60) + 2.5);
    } else if (STRIP == 1) {
        p = vec2(at(key + i, 60) + 2.5, at(key + i + 300, 60) + 2.5);
    } else {
        p = vec2(at(key, 40) + 0.3 + 9 * (i / 2) + 2 * (i & 1),
                 at(key + 1, 48) + 0.4 + 12 * (i & 1) * ((strip & 1) * 2 - 1) + i);
    }
    int own = (key * 7 + i * 13) & 127;
#ifdef ROOT
    own = push.words.w[own];
#endif
#ifndef POSITION_ONLY
    smooth_value = at(key + i, 200) / 255;
    flat_value = float(own) / 255;
    block.whole[i & 1] = ivec2(own, -own);
    block.whole[~i & 1] = ivec2(own + 1, 0);
    block.more = vec2(at(key + i + 77, 100) / 255, 0);
#endif
#ifdef LAYER
    gl_Layer = own & 3;
#endif
#ifdef CASCADE
    gl_Layer = 1 + gl_InvocationID;
#endif
#ifdef VIEWPORT
    gl_ViewportIndex = own & 3;
#endif
#ifdef PRIMITIVE
    gl_PrimitiveID = own + gl_PrimitiveIDIn;
#endif
    gl_Position = vec4(p / 32 - 1, at(key + i, 180) / 100 - 0.9, 1);
    gl_PointSize = 1;
    EmitVertex();
}
void main() {
#ifdef TIME
    for (int i = 0; i < 4; i++) vertex(number[0] * 9 + gl_InvocationID, 0, i);
    return;
#endif
    int key = gl_InvocationID * 101 + gl_PrimitiveIDIn * 29;
    for (int i = 0; i < number.length(); i++) key += number[i] * (i + 3);
    int left = 24;
    for (int strip = 0; strip < 5; strip++) {
        int count = min(1 + (key + strip * 3) % 7, left);
        left -= count;
        if (count == 0) break;
        for (int i = 0; i < count; i++) vertex(key + strip * 40, strip, i);
        if (strip < 4) EndPrimitive();
        if (strip == 2 && (key & 1) != 0) EndPrimitive();
    }
    if ((key & 3) == 1) return;
    for (int i = 0; i < 4; i++) vertex(key + 900, 5, i);
}
