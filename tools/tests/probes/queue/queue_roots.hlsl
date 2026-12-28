// SPDX-License-Identifier: MIT
// Reuse the indexed draw and its integer reference. Each table has
// a distinct weight so swapping two root parameters is observable.
#include "queue_scale.hlsl"

cbuffer T0 : register(b1) { uint a; };
cbuffer T1 : register(b2) { uint b; };
cbuffer T2 : register(b3) { uint c; };
cbuffer T3 : register(b4) { uint d; };

uint tables() { return a + 3u * b + 5u * c + 7u * d; }
uint roots(float4 p : SV_Position) : SV_Target { return shade(p, tables()); }
uint rootsAlt(float4 p : SV_Position) : SV_Target { return shade(p, tables() + 7u); }
