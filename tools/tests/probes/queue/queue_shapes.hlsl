// SPDX-License-Identifier: MIT
cbuffer Draw : register(b0) { uint seed; };
float4 vs(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3.0 : -1.0, i == 2 ? 3.0 : -1.0, 0, 1);
}

uint shade(float4 p, uint offset) {
    uint x = seed + uint(p.x) + 64u * uint(p.y) + offset;
    return (x ^ (x >> 13)) * 1664525u + 1013904223u;
}
uint ps(float4 p : SV_Position) : SV_Target { return shade(p, 0); }
uint alternate(float4 p : SV_Position) : SV_Target { return shade(p, 7); }
