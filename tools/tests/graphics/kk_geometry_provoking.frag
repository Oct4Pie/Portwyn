#version 460
#ifndef POSITION_ONLY
layout(location = 0) in float smooth_value;
layout(location = 1) flat in float flat_value;
layout(location = 2) in Block {
    flat ivec2 whole[2];
    smooth vec2 more;
} block;
#endif
layout(location = 0) out vec4 color;
void main() {
#ifdef POSITION_ONLY
    color = vec4(gl_FrontFacing ? 1 : 0.5, gl_FragCoord.z, 0, 1);
#else
    int last = block.whole[0].x > block.whole[1].x ? 1 : 0;
    float third = float(block.whole[last].x + (block.whole[last].y == -block.whole[last].x ? 0 : 99)) / 255;
#ifdef PRIMITIVE
    third = float(gl_PrimitiveID & 255) / 255;
#endif
#ifdef READ_LAYER
    third = float(gl_Layer) / 4;
#endif
    color = vec4(smooth_value + block.more.x, flat_value, third, gl_FrontFacing ? 1 : 0.5);
#endif
}
