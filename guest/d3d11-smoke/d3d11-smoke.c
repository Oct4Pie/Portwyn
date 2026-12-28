#define COBJMACROS
#define WIN32_LEAN_AND_MEAN

#include <d3d11.h>
#include <d3dcompiler.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "../legacy-compat/texture_pattern.h"

enum {
    TEST_WIDTH = PORTWYN_PATTERN_TARGET,
    TEST_HEIGHT = PORTWYN_PATTERN_TARGET,
};

static void release_unknown(IUnknown **object)
{
    if (*object) {
        IUnknown_Release(*object);
        *object = NULL;
    }
}

static int failed(const char *operation, HRESULT result)
{
    if (SUCCEEDED(result))
        return 0;

    fprintf(stderr, "%s failed: HRESULT 0x%08" PRIx32 "\n",
            operation, (uint32_t)result);
    return 1;
}

static const char vertex_source[] =
    "struct O { float4 pos:SV_Position; float2 uv:TEXCOORD0; };"
    "O main(uint id:SV_VertexID) { O o; o.uv=float2(id&1,id>>1);"
    "o.pos=float4(o.uv*float2(2,-2)+float2(-1,1),0,1); return o; }";
static const char pixel_source[] =
    "Texture2D tex:register(t0); SamplerState samp:register(s0);"
    "float4 main(float4 pos:SV_Position,float2 uv:TEXCOORD0):SV_Target"
    "{ return tex.Sample(samp,uv); }";

static int compile_shader(const char *source, const char *profile, ID3DBlob **blob)
{
    ID3DBlob *errors = NULL;
    HRESULT result = D3DCompile(source, strlen(source), NULL, NULL, NULL, "main",
                                profile, 0, 0, blob, &errors);
    if (errors) {
        fprintf(stderr, "%.*s\n", (int)ID3D10Blob_GetBufferSize(errors),
                (const char *)ID3D10Blob_GetBufferPointer(errors));
        ID3D10Blob_Release(errors);
    }
    return !failed(profile, result);
}

/* Leave the pattern texture drawn over the bound 64x64 target. */
static int draw_pattern(ID3D11Device *device, ID3D11DeviceContext *context)
{
    static const D3D11_TEXTURE2D_DESC texture_desc = {
        .Width = 2, .Height = 2, .MipLevels = 1, .ArraySize = 1,
        .Format = DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc = { .Count = 1 },
        .Usage = D3D11_USAGE_IMMUTABLE, .BindFlags = D3D11_BIND_SHADER_RESOURCE,
    };
    static const D3D11_SUBRESOURCE_DATA texels = {portwyn_pattern, sizeof(portwyn_pattern[0]), 0};
    static const D3D11_SAMPLER_DESC sampler_desc = {
        .Filter = D3D11_FILTER_MIN_MAG_MIP_POINT,
        .AddressU = D3D11_TEXTURE_ADDRESS_CLAMP, .AddressV = D3D11_TEXTURE_ADDRESS_CLAMP,
        .AddressW = D3D11_TEXTURE_ADDRESS_CLAMP, .ComparisonFunc = D3D11_COMPARISON_NEVER,
        .MaxLOD = D3D11_FLOAT32_MAX,
    };
    const D3D11_VIEWPORT viewport = {0, 0, TEST_WIDTH, TEST_HEIGHT, 0, 1};
    ID3DBlob *vertex_code = NULL;
    ID3DBlob *pixel_code = NULL;
    ID3D11VertexShader *vertex = NULL;
    ID3D11PixelShader *pixel = NULL;
    ID3D11Texture2D *texture = NULL;
    ID3D11ShaderResourceView *resource = NULL;
    ID3D11SamplerState *sampler = NULL;
    int ok = 0;

    if (!compile_shader(vertex_source, "vs_4_0", &vertex_code) ||
        !compile_shader(pixel_source, "ps_4_0", &pixel_code) ||
        failed("CreateVertexShader", ID3D11Device_CreateVertexShader(
            device, ID3D10Blob_GetBufferPointer(vertex_code),
            ID3D10Blob_GetBufferSize(vertex_code), NULL, &vertex)) ||
        failed("CreatePixelShader", ID3D11Device_CreatePixelShader(
            device, ID3D10Blob_GetBufferPointer(pixel_code),
            ID3D10Blob_GetBufferSize(pixel_code), NULL, &pixel)) ||
        failed("CreateTexture2D(pattern)", ID3D11Device_CreateTexture2D(
            device, &texture_desc, &texels, &texture)) ||
        failed("CreateShaderResourceView", ID3D11Device_CreateShaderResourceView(
            device, (ID3D11Resource *)texture, NULL, &resource)) ||
        failed("CreateSamplerState", ID3D11Device_CreateSamplerState(device, &sampler_desc, &sampler)))
        goto out;
    ID3D11DeviceContext_RSSetViewports(context, 1, &viewport);
    ID3D11DeviceContext_IASetPrimitiveTopology(context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext_VSSetShader(context, vertex, NULL, 0);
    ID3D11DeviceContext_PSSetShader(context, pixel, NULL, 0);
    ID3D11DeviceContext_PSSetShaderResources(context, 0, 1, &resource);
    ID3D11DeviceContext_PSSetSamplers(context, 0, 1, &sampler);
    ID3D11DeviceContext_Draw(context, 4, 0);
    ok = 1;
out:
    release_unknown((IUnknown **)&sampler);
    release_unknown((IUnknown **)&resource);
    release_unknown((IUnknown **)&texture);
    release_unknown((IUnknown **)&pixel);
    release_unknown((IUnknown **)&vertex);
    release_unknown((IUnknown **)&pixel_code);
    release_unknown((IUnknown **)&vertex_code);
    return ok;
}

int main(void)
{
    ID3D11Device *device = NULL;
    ID3D11DeviceContext *context = NULL;
    ID3D11Texture2D *target = NULL;
    ID3D11Texture2D *staging = NULL;
    ID3D11RenderTargetView *view = NULL;
    D3D_FEATURE_LEVEL feature_level = 0;
    D3D11_TEXTURE2D_DESC target_desc = {
        .Width = TEST_WIDTH,
        .Height = TEST_HEIGHT,
        .MipLevels = 1,
        .ArraySize = 1,
        .Format = DXGI_FORMAT_R8G8B8A8_UNORM,
        .SampleDesc = { .Count = 1, .Quality = 0 },
        .Usage = D3D11_USAGE_DEFAULT,
        .BindFlags = D3D11_BIND_RENDER_TARGET,
    };
    D3D11_TEXTURE2D_DESC staging_desc = target_desc;
    D3D11_MAPPED_SUBRESOURCE mapped = {0};
    const FLOAT clear[4] = {0.2f, 0.4f, 0.8f, 1.0f};
    HRESULT result;
    unsigned x;
    unsigned y;
    int status = 1;

    result = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0,
                               NULL, 0, D3D11_SDK_VERSION, &device,
                               &feature_level, &context);
    if (failed("D3D11CreateDevice", result))
        goto out;

    result = ID3D11Device_CreateTexture2D(device, &target_desc, NULL, &target);
    if (failed("CreateTexture2D(target)", result))
        goto out;

    result = ID3D11Device_CreateRenderTargetView(device,
                                                  (ID3D11Resource *)target,
                                                  NULL, &view);
    if (failed("CreateRenderTargetView", result))
        goto out;

    staging_desc.Usage = D3D11_USAGE_STAGING;
    staging_desc.BindFlags = 0;
    staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    result = ID3D11Device_CreateTexture2D(device, &staging_desc, NULL, &staging);
    if (failed("CreateTexture2D(staging)", result))
        goto out;

    ID3D11DeviceContext_ClearRenderTargetView(context, view, clear);
    ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)staging,
                                    (ID3D11Resource *)target);
    result = ID3D11DeviceContext_Map(context, (ID3D11Resource *)staging, 0,
                                     D3D11_MAP_READ, 0, &mapped);
    if (failed("Map(staging)", result))
        goto out;

    for (y = 0; y < TEST_HEIGHT; ++y) {
        const uint8_t *row = (const uint8_t *)mapped.pData + y * mapped.RowPitch;
        for (x = 0; x < TEST_WIDTH; ++x) {
            const uint8_t *pixel = row + x * 4;

            if (pixel[0] != 51 || pixel[1] != 102 ||
                pixel[2] != 204 || pixel[3] != 255) {
                fprintf(stderr,
                        "pixel mismatch at %u,%u: %02x %02x %02x %02x\n",
                        x, y, pixel[0], pixel[1], pixel[2], pixel[3]);
                ID3D11DeviceContext_Unmap(context,
                                          (ID3D11Resource *)staging, 0);
                goto out;
            }
        }
    }
    ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)staging, 0);

    ID3D11DeviceContext_OMSetRenderTargets(context, 1, &view, NULL);
    if (!draw_pattern(device, context))
        goto out;
    ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)staging,
                                    (ID3D11Resource *)target);
    result = ID3D11DeviceContext_Map(context, (ID3D11Resource *)staging, 0,
                                     D3D11_MAP_READ, 0, &mapped);
    if (failed("Map(pattern)", result))
        goto out;
    if (portwyn_check_pattern("PORTWYN_D3D11_TEXTURE_READBACK_OK", mapped.pData, mapped.RowPitch, 0))
        status = 0;
    ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)staging, 0);
    ID3D11DeviceContext_Flush(context);
    printf("d3d11-smoke feature-level=0x%04x\n", (unsigned)feature_level);

out:
    if (context)
        ID3D11DeviceContext_ClearState(context);
    release_unknown((IUnknown **)&view);
    release_unknown((IUnknown **)&staging);
    release_unknown((IUnknown **)&target);
    release_unknown((IUnknown **)&context);
    release_unknown((IUnknown **)&device);
    return status;
}
