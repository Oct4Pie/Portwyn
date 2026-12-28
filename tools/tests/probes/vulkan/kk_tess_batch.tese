#version 450
#ifdef PORTWYN_TESS_POINT_HEAP
layout(triangles,equal_spacing,ccw,point_mode) in;
#else
layout(triangles,equal_spacing,ccw) in;
#endif
layout(location=0) in vec4 tcColor[];
layout(location=0) out vec4 gColor;
void main() {
#ifdef PORTWYN_TESS_POINT_HEAP
    // Point mode takes the geometry heap path. Hit the same eight pixel
    // centers checked by the triangle fixture in its 64 by 64 target.
    gl_Position=vec4(gl_in[2].gl_Position.x+1.0/64.0,1.0/64.0,0.5,1.0);
#else
    gl_Position=gl_TessCoord.x*gl_in[0].gl_Position+gl_TessCoord.y*gl_in[1].gl_Position+gl_TessCoord.z*gl_in[2].gl_Position;
#endif
    gColor=tcColor[0];
}
