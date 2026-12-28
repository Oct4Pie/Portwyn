#version 460
// Records a value fetched from a vertex buffer.
layout(set=0, binding=0, std430) buffer Result { uint values[64]; } result;
layout(location=0) in uint fetched;
void main() {
    result.values[gl_InstanceIndex] = fetched;
    gl_Position = vec4(0);
}
