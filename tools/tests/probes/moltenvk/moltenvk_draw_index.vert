#version 460
// Records the draw number of each draw of an indirect call.
layout(set=0, binding=0, std430) buffer Result { uint values[64]; } result;
void main() {
    result.values[16 + gl_DrawID] = gl_DrawID + 1;
    gl_Position = vec4(0);
}
