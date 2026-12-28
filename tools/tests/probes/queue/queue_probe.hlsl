RWStructuredBuffer<uint> outputWords : register(u0);
cbuffer Parameters : register(b0) { uint base, seed, rounds; };
[numthreads(64,1,1)]
void main(uint lane : SV_GroupIndex) {
    uint j = base + lane;
    uint x = seed + j;
    [loop] for (uint i = 0; i < rounds; ++i)
        x = (x ^ (x >> 13)) * 1664525u + 1013904223u;
    outputWords[j] = x;
}
