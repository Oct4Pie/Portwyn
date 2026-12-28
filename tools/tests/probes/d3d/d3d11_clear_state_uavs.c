/* ClearState has to unbind every UAV: a shader that writes to an empty slot must not reach the old buffer.
 * d3d11_clear_state_uavs [OUT] */
#define COBJMACROS
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define SLOTS 4
static FILE *result;
#define CHECK(hr) do { HRESULT r = (hr); if (FAILED(r)) { fprintf(result, "FAIL line %d: %08lx\n", __LINE__, (unsigned long)r); fclose(result); return 2; } } while (0)

static ID3D11ComputeShader *shader(ID3D11Device *device, const char *value)
{
    static const char source[] =
        "RWBuffer<uint> a : register(u0); RWBuffer<uint> b : register(u1);"
        "RWBuffer<uint> c : register(u2); RWBuffer<uint> d : register(u3);"
        "[numthreads(1, 1, 1)] void main() { a[0] = VALUE; b[0] = VALUE; c[0] = VALUE; d[0] = VALUE; }";
    D3D_SHADER_MACRO macros[] = {{"VALUE", value}, {NULL, NULL}};
    ID3D11ComputeShader *cs = NULL;
    ID3DBlob *code = NULL;
    if (FAILED(D3DCompile(source, strlen(source), NULL, macros, NULL, "main", "cs_5_0", 0, 0, &code, NULL))) return NULL;
    ID3D11Device_CreateComputeShader(device, ID3D10Blob_GetBufferPointer(code), ID3D10Blob_GetBufferSize(code), NULL, &cs);
    ID3D10Blob_Release(code);
    return cs;
}

int main(int argc, char **argv)
{
    ID3D11UnorderedAccessView *views[SLOTS];
    ID3D11Buffer *buffers[SLOTS], *staging;
    ID3D11ComputeShader *first, *second;
    ID3D11DeviceContext *context;
    ID3D11Device *device;
    D3D11_BUFFER_DESC desc = {4, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, 0, 0, 0};
    D3D11_UNORDERED_ACCESS_VIEW_DESC view = {DXGI_FORMAT_R32_UINT, D3D11_UAV_DIMENSION_BUFFER, {.Buffer = {0, 1, 0}}};
    D3D11_MAPPED_SUBRESOURCE mapped;
    int bad = 0;

    result = argc > 1 ? fopen(argv[1], "w") : stdout;
    if (!result) return 1;
    CHECK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &device, NULL, &context));
    for (int i = 0; i < SLOTS; i++)
    {
        CHECK(ID3D11Device_CreateBuffer(device, &desc, NULL, &buffers[i]));
        CHECK(ID3D11Device_CreateUnorderedAccessView(device, (ID3D11Resource *)buffers[i], &view, &views[i]));
    }
    desc.Usage = D3D11_USAGE_STAGING; desc.BindFlags = 0; desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    CHECK(ID3D11Device_CreateBuffer(device, &desc, NULL, &staging));
    first = shader(device, "1");
    second = shader(device, "2");
    if (!first || !second) { fprintf(result, "FAIL no shader\n"); return 3; }

    ID3D11DeviceContext_CSSetUnorderedAccessViews(context, 0, SLOTS, views, NULL);
    ID3D11DeviceContext_CSSetShader(context, first, NULL, 0);
    ID3D11DeviceContext_Dispatch(context, 1, 1, 1);
    ID3D11DeviceContext_ClearState(context);
    ID3D11DeviceContext_CSSetShader(context, second, NULL, 0);
    ID3D11DeviceContext_Dispatch(context, 1, 1, 1);

    for (int i = 0; i < SLOTS; i++)
    {
        uint32_t value;
        ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)staging, (ID3D11Resource *)buffers[i]);
        CHECK(ID3D11DeviceContext_Map(context, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &mapped));
        value = *(const uint32_t *)mapped.pData;
        ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)staging, 0);
        if (value != 1) { fprintf(result, "FAIL slot %d holds %u\n", i, value); bad++; }
    }
    if (!bad) fprintf(result, "PASS %d slots unbound\n", SLOTS);
    fclose(result);
    return bad ? 4 : 0;
}
