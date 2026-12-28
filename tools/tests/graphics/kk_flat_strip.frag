#version 460
/* Green when the number is the first vertex's, blue when it is the last's. */
layout(location = 0) flat in int id;
layout(location = 1) in vec2 at;
layout(location = 0) out vec4 color;
void main() {
    int first;
    float edge;
    if (LINES == 1) {
        first = int(floor(at.x));
        edge = min(fract(at.x), 1 - fract(at.x));
    } else {
        float apex = 2 * floor(at.x / 2) + 1;
        float side = abs(at.x - apex) - (1 - at.y);
        first = int(side < 0 ? apex - 1 : at.x > apex ? apex : apex - 2);
        edge = abs(side);
    }
    if (edge < 0.1) discard;
    int last = first + (LINES == 1 ? 1 : 2);
    color = id == first ? vec4(0, 1, 0, 1) : id == last ? vec4(0, 0, 1, 1) : vec4(1, 0, 0, 1);
}
