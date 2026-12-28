#version 460
layout(location=0) in uint salt; layout(location=0) out vec4 c;
uint h(uint x){x^=x>>16;x*=0x7feb352du;x^=x>>15;x*=0x846ca68bu;return x^(x>>16);}
void main(){uint a=h(salt^uint(gl_VertexIndex)),b=h(a+uint(gl_InstanceIndex)*77u+uint(gl_DrawID)*1013u);
 gl_Position=vec4(float(b&1023u)/512.-1.,float((b>>10)&1023u)/512.-1.,float(b>>20)/4096.,1.); gl_PointSize=1.;
 c=vec4(float(a&63u),float((a>>6)&63u),float((a>>12)&63u),16.)/255.;}
