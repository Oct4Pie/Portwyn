// SPDX-License-Identifier: MIT
cbuffer Draw : register(b0) { uint seed; };
float4 vs(uint i : SV_VertexID) : SV_Position {
    uint pixel = i / 3;
    float2 p = float2(pixel % 320, pixel / 320);
    p += float2(i % 3 == 1 ? 1.5 : 0, i % 3 == 2 ? 1.5 : 0);
    return float4(p * float2(2.0 / 320, -2.0 / 32) + float2(-1, 1), 0, 1);
}
uint shade(float4 p, uint offset) {
    uint x = seed + uint(p.x) + 320u * uint(p.y) + offset;
    return (x ^ (x >> 13)) * 1664525u + 1013904223u;
}
uint ps(float4 p : SV_Position) : SV_Target { return shade(p, 0); }
uint alternate(float4 p : SV_Position) : SV_Target { return shade(p, 7); }
