// SPDX-License-Identifier: MIT
#include <d3d12.h>
#include "probe_dxil.h"
#ifdef PROBE_SHAPES
#include "vs_dxil.h"
#include "ps_dxil.h"
#include "alternate_dxil.h"
#endif
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <cstring>

using Microsoft::WRL::ComPtr;
#define DX_OK(x) do { HRESULT hr_ = (x); if (FAILED(hr_)) { \
    std::fprintf(stderr, "%s: HRESULT %08lx\n", #x, (unsigned long)hr_); std::exit(2); } } while (0)

struct Backend {
    const char *name = "dx12";
    ComPtr<ID3D12Device> dev;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> lists[tiles];
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pipeline;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12Resource> out, readback;
#ifdef PROBE_TABLES
    ComPtr<ID3D12DescriptorHeap> tables;
    unsigned stride{}, period{};

    void createTables() {
        D3D12_DESCRIPTOR_HEAP_DESC heap{};
        heap.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        heap.NumDescriptors = tiles;
        heap.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        DX_OK(dev->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&tables)));
        stride = dev->GetDescriptorHandleIncrementSize(heap.Type);
        auto handle = tables->GetCPUDescriptorHandleForHeapStart();
        for (unsigned i = 0; i < tiles; ++i) {
            D3D12_UNORDERED_ACCESS_VIEW_DESC view{};
            view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
            view.Buffer.FirstElement = i * lanes;
            view.Buffer.NumElements = words - i * lanes;
            view.Buffer.StructureByteStride = sizeof(uint32_t);
            dev->CreateUnorderedAccessView(out.Get(), nullptr, &view, handle);
            handle.ptr += stride;
        }
    }
#endif
#ifdef PROBE_TIMESTAMPS
    ComPtr<ID3D12QueryHeap> timings;
    UINT64 frequency{};
    double elapsed() {
        UINT64 ticks[2];
        std::memcpy(ticks, static_cast<const char *>(map) + bytes, sizeof(ticks));
        REQUIRE(ticks[1] >= ticks[0]);
        return (ticks[1] - ticks[0]) * 1e6 / frequency;
    }
#endif
    UINT64 value{};
    HANDLE event{};
    void *map{};
    static constexpr UINT bytes = words * sizeof(uint32_t);
#ifdef PROBE_SHAPES
#include "queue_shapes_dx12.inc"
#endif

    void buffer(ID3D12Resource **target, bool host) {
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = host ? D3D12_HEAP_TYPE_READBACK : D3D12_HEAP_TYPE_DEFAULT;
        heap.CreationNodeMask = heap.VisibleNodeMask = 1;
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = bytes;
#ifdef PROBE_TIMESTAMPS
        if (host) d.Width += 2 * sizeof(UINT64);
#endif
        d.Height = d.DepthOrArraySize = d.MipLevels = d.SampleDesc.Count = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        d.Flags = host ? D3D12_RESOURCE_FLAG_NONE : D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        auto state = host ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        DX_OK(dev->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &d, state, nullptr,
                                             IID_PPV_ARGS(target)));
    }

    Backend() {
        ComPtr<IDXGIFactory4> factory;
        ComPtr<IDXGIAdapter1> adapter;
        DX_OK(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
        DX_OK(factory->EnumAdapters1(0, &adapter));
        DXGI_ADAPTER_DESC1 ad{};
        DX_OK(adapter->GetDesc1(&ad));
        REQUIRE(!(ad.Flags & DXGI_ADAPTER_FLAG_SOFTWARE));
        std::fprintf(stderr, "GPU=%ls vendor=%x device=%x\n", ad.Description, ad.VendorId, ad.DeviceId);
        DX_OK(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&dev)));
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        DX_OK(dev->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)));
#ifdef PROBE_TIMESTAMPS
        D3D12_QUERY_HEAP_DESC tc{};
        tc.Type = D3D12_QUERY_HEAP_TYPE_TIMESTAMP;
        tc.Count = 2;
        DX_OK(queue->GetTimestampFrequency(&frequency));
        REQUIRE(frequency > 0);
        DX_OK(dev->CreateQueryHeap(&tc, IID_PPV_ARGS(&timings)));
#endif
        DX_OK(dev->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)));
        DX_OK(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        REQUIRE(event != nullptr);
        buffer(out.GetAddressOf(), false);
        buffer(readback.GetAddressOf(), true);
        DX_OK(readback->Map(0, nullptr, &map));

        ComPtr<ID3DBlob> signature;
        D3D12_ROOT_PARAMETER param[2]{};
#ifdef PROBE_TABLES
        createTables();
        D3D12_DESCRIPTOR_RANGE range{};
        range.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_UAV;
        range.NumDescriptors = 1;
        param[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        param[0].DescriptorTable = {1, &range};
#else
        param[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
#endif
        param[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        param[1].Constants.Num32BitValues = 3;
        D3D12_ROOT_SIGNATURE_DESC rs{};
        rs.NumParameters = 2;
        rs.pParameters = param;
        DX_OK(D3D12SerializeRootSignature(&rs, D3D_ROOT_SIGNATURE_VERSION_1, &signature, nullptr));
        DX_OK(dev->CreateRootSignature(0, signature->GetBufferPointer(), signature->GetBufferSize(),
                                       IID_PPV_ARGS(&root)));
        D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};
        ps.pRootSignature = root.Get();
        ps.CS = {probe_dxil, sizeof(probe_dxil)};
        DX_OK(dev->CreateComputePipelineState(&ps, IID_PPV_ARGS(&pipeline)));
#ifdef PROBE_SHAPES
        create_draw();
#endif
        for (auto& l : lists) {
            DX_OK(dev->CreateCommandList(0, desc.Type, allocator.Get(), pipeline.Get(), IID_PPV_ARGS(&l)));
            DX_OK(l->Close());
        }
    }

    void reset() {
        DX_OK(allocator->Reset());
#ifdef PROBE_BUNDLES
        if (pack) DX_OK(bundleAllocator->Reset());
#endif
    }
    void record(unsigned i, unsigned first, unsigned count, unsigned seed, unsigned rounds, bool last) {
        auto l = lists[i].Get();
#ifdef PROBE_BUNDLES
        if (pack) {
            auto child = bundles[i].Get();
            DX_OK(child->Reset(bundleAllocator.Get(), pipeline.Get()));
            child->SetComputeRootSignature(root.Get());
            child->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
            uint32_t params[] = {first * lanes, seed, rounds};
            child->SetComputeRoot32BitConstants(1, 3, params, 0);
            child->Dispatch(1, 1, 1);
            DX_OK(child->Close());
            if (!last) return;
            l = lists[0].Get();
            DX_OK(l->Reset(allocator.Get(), nullptr));
            for (auto& b : bundles) l->ExecuteBundle(b.Get());
            count = 0;
        } else
#endif
        {
            DX_OK(l->Reset(allocator.Get(), pipeline.Get()));
#ifdef PROBE_TIMESTAMPS
            if (!i) l->EndQuery(timings.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
#endif
            l->SetComputeRootSignature(root.Get());
#ifdef PROBE_TABLES
            auto heap = tables.Get();
            l->SetDescriptorHeaps(1, &heap);
            REQUIRE(first == 0 && count == tiles && period > 0);
#else
            l->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
#endif
        }
        for (unsigned j = first; j < first + count; ++j) {
#ifdef PROBE_TABLES
            // Moving the UAV base must leave the global output index and value unchanged.
            unsigned origin = j - j % period;
            if (j == origin) {
                auto handle = tables->GetGPUDescriptorHandleForHeapStart();
                handle.ptr += origin * stride;
                l->SetComputeRootDescriptorTable(0, handle);
            }
            uint32_t params[] = {(j - origin) * lanes, seed + origin * lanes, rounds};
#else
            uint32_t params[] = {j * lanes, seed, rounds};
#endif
            l->SetComputeRoot32BitConstants(1, 3, params, 0);
            l->Dispatch(1, 1, 1);
        }
        if (last) {
#ifdef PROBE_TIMESTAMPS
            l->EndQuery(timings.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
            l->ResolveQueryData(timings.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, readback.Get(), bytes);
#endif
            D3D12_RESOURCE_BARRIER b{};
            b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            b.Transition.pResource = out.Get();
            b.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            l->ResourceBarrier(1, &b);
            l->CopyBufferRegion(readback.Get(), 0, out.Get(), 0, bytes);
            std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
            l->ResourceBarrier(1, &b);
        }
        DX_OK(l->Close());
    }
    void submit(unsigned i, bool drain, unsigned count = 1) {
#ifdef PROBE_BUNDLES
        if (pack) count = 1;
#endif
        ID3D12CommandList *batch[tiles];
        for (unsigned j = 0; j < count; ++j) batch[j] = lists[i + j].Get();
        queue->ExecuteCommandLists(count, batch);
        if (drain) DX_OK(queue->Signal(fence.Get(), ++value));
    }
    void wait() {
        DX_OK(fence->SetEventOnCompletion(value, event));
        REQUIRE(WaitForSingleObject(event, 10000) == WAIT_OBJECT_0);
        REQUIRE(fence->GetCompletedValue() == value);
    }
    const uint32_t *read() { return static_cast<const uint32_t *>(map); }
    ~Backend() {
        D3D12_RANGE written{0, 0};
        readback->Unmap(0, &written);
        CloseHandle(event);
    }
};
