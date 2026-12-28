/* Upload the pattern texture, draw it to a 64x64 target and read that back. */
#include <d3dcompiler.h>
#include "../legacy-compat/texture_pattern.h"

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

enum { PATTERN_PITCH = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT };

static HRESULT create_image(ID3D12Device *device, unsigned size, D3D12_RESOURCE_FLAGS flags,
                            D3D12_RESOURCE_STATES state, ID3D12Resource **image)
{
    const D3D12_HEAP_PROPERTIES heap = {.Type = D3D12_HEAP_TYPE_DEFAULT};
    const D3D12_RESOURCE_DESC desc = {
        .Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D, .Width = size, .Height = size,
        .DepthOrArraySize = 1, .MipLevels = 1, .Format = DXGI_FORMAT_R8G8B8A8_UNORM,
        .SampleDesc = {.Count = 1}, .Flags = flags,
    };
    return ID3D12Device_CreateCommittedResource(device, &heap, D3D12_HEAP_FLAG_NONE, &desc, state, NULL,
                                                &IID_ID3D12Resource, (void **)image);
}

static void image_barrier(ID3D12GraphicsCommandList *list, ID3D12Resource *image,
                          D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after)
{
    const D3D12_RESOURCE_BARRIER barrier = {
        .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = {image, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after},
    };
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
}

static void copy_image(ID3D12GraphicsCommandList *list, ID3D12Resource *buffer, ID3D12Resource *image,
                       unsigned size, int upload)
{
    const D3D12_TEXTURE_COPY_LOCATION linear = {
        .pResource = buffer, .Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        .PlacedFootprint.Footprint = {DXGI_FORMAT_R8G8B8A8_UNORM, size, size, 1, PATTERN_PITCH},
    };
    const D3D12_TEXTURE_COPY_LOCATION tiled = {
        .pResource = image, .Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    };
    ID3D12GraphicsCommandList_CopyTextureRegion(list, upload ? &tiled : &linear, 0, 0, 0,
                                                upload ? &linear : &tiled, NULL);
}

static int check_texture(ID3D12Device *device, ID3D12CommandQueue *queue)
{
    const D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    const D3D12_ROOT_PARAMETER parameter = {
        .ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        .DescriptorTable = {1, &range}, .ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL,
    };
    const D3D12_STATIC_SAMPLER_DESC sampler = {
        .Filter = D3D12_FILTER_MIN_MAG_MIP_POINT, .AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        .AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP, .AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        .ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER, .MaxLOD = D3D12_FLOAT32_MAX,
        .ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL,
    };
    const D3D12_ROOT_SIGNATURE_DESC root_desc = {1, &parameter, 1, &sampler, D3D12_ROOT_SIGNATURE_FLAG_NONE};
    const D3D12_DESCRIPTOR_HEAP_DESC resources_desc = {
        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
    const D3D12_DESCRIPTOR_HEAP_DESC targets_desc = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, 0, 0};
    const D3D12_VIEWPORT viewport = {0, 0, PORTWYN_PATTERN_TARGET, PORTWYN_PATTERN_TARGET, 0, 1};
    const D3D12_RECT scissor = {0, 0, PORTWYN_PATTERN_TARGET, PORTWYN_PATTERN_TARGET};
    const D3D12_RANGE nothing = {0, 0};
    const float black[4] = {0, 0, 0, 1};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pipeline_desc = {
        .SampleMask = UINT_MAX,
        .RasterizerState = {.FillMode = D3D12_FILL_MODE_SOLID, .CullMode = D3D12_CULL_MODE_NONE},
        .BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL,
        .PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        .NumRenderTargets = 1, .RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc.Count = 1,
    };
    ID3DBlob *signature = NULL, *vertex = NULL, *pixel = NULL;
    ID3D12RootSignature *root = NULL;
    ID3D12PipelineState *pipeline = NULL;
    ID3D12DescriptorHeap *resources = NULL, *targets = NULL;
    ID3D12Resource *upload = NULL, *texture = NULL, *target = NULL, *readback = NULL;
    ID3D12CommandAllocator *allocator = NULL;
    ID3D12GraphicsCommandList *list = NULL;
    ID3D12Fence *fence = NULL;
    D3D12_CPU_DESCRIPTOR_HANDLE resource_cpu, target_cpu;
    D3D12_GPU_DESCRIPTOR_HANDLE resource_gpu;
    uint8_t *mapped = NULL;
    unsigned x, y, waited;
    int ok = 0;

    if (!compile_shader(vertex_source, "vs_5_0", &vertex) || !compile_shader(pixel_source, "ps_5_0", &pixel) ||
        failed("SerializeRootSignature", D3D12SerializeRootSignature(
            &root_desc, D3D_ROOT_SIGNATURE_VERSION_1, &signature, NULL)) ||
        failed("CreateRootSignature", ID3D12Device_CreateRootSignature(
            device, 0, ID3D10Blob_GetBufferPointer(signature), ID3D10Blob_GetBufferSize(signature),
            &IID_ID3D12RootSignature, (void **)&root)))
        goto out;
    pipeline_desc.pRootSignature = root;
    pipeline_desc.VS = (D3D12_SHADER_BYTECODE){ID3D10Blob_GetBufferPointer(vertex), ID3D10Blob_GetBufferSize(vertex)};
    pipeline_desc.PS = (D3D12_SHADER_BYTECODE){ID3D10Blob_GetBufferPointer(pixel), ID3D10Blob_GetBufferSize(pixel)};
    if (failed("CreateGraphicsPipelineState", ID3D12Device_CreateGraphicsPipelineState(
            device, &pipeline_desc, &IID_ID3D12PipelineState, (void **)&pipeline)) ||
        failed("CreateDescriptorHeap(srv)", ID3D12Device_CreateDescriptorHeap(
            device, &resources_desc, &IID_ID3D12DescriptorHeap, (void **)&resources)) ||
        failed("CreateDescriptorHeap(rtv)", ID3D12Device_CreateDescriptorHeap(
            device, &targets_desc, &IID_ID3D12DescriptorHeap, (void **)&targets)) ||
        failed("CreateImage(texture)", create_image(device, 2, D3D12_RESOURCE_FLAG_NONE,
                                                    D3D12_RESOURCE_STATE_COPY_DEST, &texture)) ||
        failed("CreateImage(target)", create_image(device, PORTWYN_PATTERN_TARGET,
                                                   D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                                                   D3D12_RESOURCE_STATE_RENDER_TARGET, &target)) ||
        failed("CreateBuffer(texels)", create_buffer(device, PATTERN_PITCH * 2, D3D12_HEAP_TYPE_UPLOAD,
                                                     D3D12_RESOURCE_STATE_GENERIC_READ, &upload)) ||
        failed("CreateBuffer(pattern)", create_buffer(device, PATTERN_PITCH * PORTWYN_PATTERN_TARGET,
                                                      D3D12_HEAP_TYPE_READBACK,
                                                      D3D12_RESOURCE_STATE_COPY_DEST, &readback)) ||
        failed("CreateCommandAllocator", ID3D12Device_CreateCommandAllocator(
            device, D3D12_COMMAND_LIST_TYPE_DIRECT, &IID_ID3D12CommandAllocator, (void **)&allocator)) ||
        failed("CreateCommandList", ID3D12Device_CreateCommandList(
            device, 0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, pipeline,
            &IID_ID3D12GraphicsCommandList, (void **)&list)) ||
        failed("CreateFence", ID3D12Device_CreateFence(device, 0, D3D12_FENCE_FLAG_NONE,
                                                       &IID_ID3D12Fence, (void **)&fence)) ||
        failed("Map(texels)", ID3D12Resource_Map(upload, 0, &nothing, (void **)&mapped)))
        goto out;
    for (y = 0; y < 2; ++y)
        for (x = 0; x < 2; ++x)
            portwyn_pattern_texel(mapped + y * PATTERN_PITCH + x * 4, x, y, 0);
    ID3D12Resource_Unmap(upload, 0, NULL);

    resource_cpu = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(resources);
    resource_gpu = ID3D12DescriptorHeap_GetGPUDescriptorHandleForHeapStart(resources);
    target_cpu = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(targets);
    ID3D12Device_CreateShaderResourceView(device, texture, NULL, resource_cpu);
    ID3D12Device_CreateRenderTargetView(device, target, NULL, target_cpu);

    copy_image(list, upload, texture, 2, 1);
    image_barrier(list, texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    ID3D12GraphicsCommandList_ClearRenderTargetView(list, target_cpu, black, 0, NULL);
    ID3D12GraphicsCommandList_OMSetRenderTargets(list, 1, &target_cpu, FALSE, NULL);
    ID3D12GraphicsCommandList_RSSetViewports(list, 1, &viewport);
    ID3D12GraphicsCommandList_RSSetScissorRects(list, 1, &scissor);
    ID3D12GraphicsCommandList_SetGraphicsRootSignature(list, root);
    ID3D12GraphicsCommandList_SetDescriptorHeaps(list, 1, &resources);
    ID3D12GraphicsCommandList_SetGraphicsRootDescriptorTable(list, 0, resource_gpu);
    ID3D12GraphicsCommandList_IASetPrimitiveTopology(list, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D12GraphicsCommandList_DrawInstanced(list, 4, 1, 0, 0);
    image_barrier(list, target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
    copy_image(list, readback, target, PORTWYN_PATTERN_TARGET, 0);
    if (failed("Close(pattern)", ID3D12GraphicsCommandList_Close(list)))
        goto out;
    ID3D12CommandQueue_ExecuteCommandLists(queue, 1, (ID3D12CommandList **)&list);
    if (failed("Signal(pattern)", ID3D12CommandQueue_Signal(queue, fence, 1)))
        goto out;
    for (waited = 0; ID3D12Fence_GetCompletedValue(fence) < 1; ++waited) {
        if (waited == 1000) {
            fprintf(stderr, "D3D12 pattern fence did not retire within 10 seconds\n");
            goto out;
        }
        Sleep(10);
    }
    if (failed("Map(pattern)", ID3D12Resource_Map(readback, 0, NULL, (void **)&mapped)))
        goto out;
    ok = portwyn_check_pattern("PORTWYN_D3D12_TEXTURE_READBACK_OK", mapped, PATTERN_PITCH, 0);
    ID3D12Resource_Unmap(readback, 0, &nothing);
out:
    release_unknown((IUnknown **)&fence);
    release_unknown((IUnknown **)&list);
    release_unknown((IUnknown **)&allocator);
    release_unknown((IUnknown **)&readback);
    release_unknown((IUnknown **)&target);
    release_unknown((IUnknown **)&texture);
    release_unknown((IUnknown **)&upload);
    release_unknown((IUnknown **)&targets);
    release_unknown((IUnknown **)&resources);
    release_unknown((IUnknown **)&pipeline);
    release_unknown((IUnknown **)&root);
    release_unknown((IUnknown **)&signature);
    release_unknown((IUnknown **)&pixel);
    release_unknown((IUnknown **)&vertex);
    return ok;
}
