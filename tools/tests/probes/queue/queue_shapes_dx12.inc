// SPDX-License-Identifier: MIT
// Additional Backend members for the independent draw cases.
    ComPtr<ID3D12Resource> color;
    ComPtr<ID3D12DescriptorHeap> heapRT;
    ComPtr<ID3D12RootSignature> drawRoot;
    ComPtr<ID3D12PipelineState> graphics[2];
    D3D12_CPU_DESCRIPTOR_HANDLE rtv{};
#ifdef PROBE_ROOTS
#include "queue_roots_dx12.inc"
#endif
#ifdef PROBE_SCALE
    ScaleState state;
    ComPtr<ID3D12Resource> indices;
#ifdef PROBE_ADDRESSES
    // Rounded Outskirts counts. Resource order is synthetic.
    static constexpr unsigned addressCount = 15125, resourceCount = 2657;
    struct Address {
        ComPtr<ID3D12Resource> buffer;
        D3D12_GPU_VIRTUAL_ADDRESS value;
    };
    std::vector<Address> addresses;
    uint64_t expectedSum = 0;
#endif
#endif
#ifdef PROBE_BUNDLES
    bool pack = false;
    ComPtr<ID3D12CommandAllocator> bundleAllocator;
    ComPtr<ID3D12GraphicsCommandList> bundles[tiles];
#endif

    void create_draw() {
        static_assert(lanes * sizeof(uint32_t) % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT == 0);
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = lanes;
        d.Height = tiles;
        d.DepthOrArraySize = d.MipLevels = d.SampleDesc.Count = 1;
        d.Format = DXGI_FORMAT_R32_UINT;
        d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap.CreationNodeMask = heap.VisibleNodeMask = 1;
        DX_OK(dev->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &d,
            D3D12_RESOURCE_STATE_RENDER_TARGET, nullptr, IID_PPV_ARGS(&color)));
        D3D12_DESCRIPTOR_HEAP_DESC hd{};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        hd.NumDescriptors = 1;
        DX_OK(dev->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heapRT)));
        rtv = heapRT->GetCPUDescriptorHandleForHeapStart();
        dev->CreateRenderTargetView(color.Get(), nullptr, rtv);

        D3D12_ROOT_PARAMETER param{};
        param.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        param.Constants.Num32BitValues = 1;
        param.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        D3D12_ROOT_SIGNATURE_DESC rs{};
        rs.NumParameters = 1;
        rs.pParameters = &param;
#ifdef PROBE_SCALE
        rs.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
        heap.Type = D3D12_HEAP_TYPE_UPLOAD;
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Format = DXGI_FORMAT_UNKNOWN;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        d.Flags = D3D12_RESOURCE_FLAG_NONE;
        d.Width = indexBytes;
        d.Height = 1;
        DX_OK(dev->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &d,
            D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&indices)));
        void *data;
        DX_OK(indices->Map(0, nullptr, &data));
        fillIndices(data);
        indices->Unmap(0, nullptr);
#ifdef PROBE_ADDRESSES
        d.Width = 256;
        addresses.resize(resourceCount);
        for (auto& a : addresses) {
            DX_OK(dev->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &d,
                D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&a.buffer)));
            a.value = a.buffer->GetGPUVirtualAddress();
            REQUIRE(a.value != 0);
        }
        for (unsigned j = 0; j < addressCount; ++j)
            expectedSum += addresses[j % resourceCount].value;
#endif
#endif
#ifndef PROBE_ROOTS
        ComPtr<ID3DBlob> sig;
        DX_OK(D3D12SerializeRootSignature(&rs, D3D_ROOT_SIGNATURE_VERSION_1, &sig, nullptr));
        DX_OK(dev->CreateRootSignature(0, sig->GetBufferPointer(), sig->GetBufferSize(),
            IID_PPV_ARGS(&drawRoot)));
#else
        (void)rs;
#endif
        D3D12_GRAPHICS_PIPELINE_STATE_DESC p{};
        p.pRootSignature = drawRoot.Get();
        p.VS = {vs_dxil, sizeof(vs_dxil)};
        p.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        p.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        p.RasterizerState.DepthClipEnable = TRUE;
        auto& rt = p.BlendState.RenderTarget[0];
        rt.SrcBlend = rt.SrcBlendAlpha = D3D12_BLEND_ONE;
        rt.DestBlend = rt.DestBlendAlpha = D3D12_BLEND_ZERO;
        rt.BlendOp = rt.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        rt.LogicOp = D3D12_LOGIC_OP_NOOP;
        rt.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        p.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        p.SampleMask = UINT_MAX;
        p.NumRenderTargets = p.SampleDesc.Count = 1;
        p.RTVFormats[0] = DXGI_FORMAT_R32_UINT;
#ifdef PROBE_ROOTS
        createRoots(p, param);
#else
        p.PS = {ps_dxil, sizeof(ps_dxil)};
        DX_OK(dev->CreateGraphicsPipelineState(&p, IID_PPV_ARGS(&graphics[0])));
        p.PS = {alternate_dxil, sizeof(alternate_dxil)};
        DX_OK(dev->CreateGraphicsPipelineState(&p, IID_PPV_ARGS(&graphics[1])));
#endif
#ifdef PROBE_BUNDLES
        auto type = D3D12_COMMAND_LIST_TYPE_BUNDLE;
        DX_OK(dev->CreateCommandAllocator(type, IID_PPV_ARGS(&bundleAllocator)));
        for (auto& b : bundles) {
            DX_OK(dev->CreateCommandList(0, type, bundleAllocator.Get(), nullptr, IID_PPV_ARGS(&b)));
            DX_OK(b->Close());
        }
#endif
    }

    void draw(unsigned i, unsigned first, unsigned count, unsigned seed, bool alternate, bool last,
              unsigned draws) {
        auto l = lists[i].Get();
#ifdef PROBE_BUNDLES
        if (pack) {
            auto child = bundles[i].Get();
            DX_OK(child->Reset(bundleAllocator.Get(), graphics[0].Get()));
            child->SetGraphicsRootSignature(drawRoot.Get());
            child->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            child->SetGraphicsRoot32BitConstant(0, seed, 0);
            child->DrawInstanced(3, 1, 0, 0);
            DX_OK(child->Close());
            if (!last) return;
            l = lists[0].Get();
            first = 0;
            count = tiles;
        }
#endif
        DX_OK(l->Reset(allocator.Get(), nullptr));
#ifdef PROBE_ROOTS
        auto *cbvs = cbvHeap.Get();
        l->SetDescriptorHeaps(1, &cbvs);
        const auto& plan = plans[unsigned(state.roots)];
        unsigned drawIndex = 0;
#else
        l->SetGraphicsRootSignature(drawRoot.Get());
#endif
        l->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        l->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        D3D12_RECT scissor{0, 0, lanes, tiles};
        l->RSSetScissorRects(1, &scissor);
#ifdef PROBE_SCALE
        (void)first;
        (void)alternate;
        (void)draws;
        D3D12_VIEWPORT viewport{0, 0, float(lanes), float(tiles), 0, 1};
        l->RSSetViewports(1, &viewport);
        D3D12_INDEX_BUFFER_VIEW ib{indices->GetGPUVirtualAddress(), indexBytes, DXGI_FORMAT_R32_UINT};
        l->IASetIndexBuffer(&ib);
#ifdef PROBE_ADDRESSES
        unsigned cursor = 0, queries = 0;
        uint64_t sum = 0;
#endif
        state.encode(count, seed,
#ifdef PROBE_ROOTS
            [&](unsigned v) {
                const auto& step = plan[drawIndex];
                if (step.setRoot) l->SetGraphicsRootSignature(layouts[step.layout].Get());
                l->SetPipelineState(variants[step.layout][v].Get());
            },
            [&](unsigned x) {
                const auto& step = plan[drawIndex];
                for (unsigned j = step.first; j < step.first + step.count; ++j)
                    l->SetGraphicsRootDescriptorTable(step.layout ? j : j + 1, handles[step.slots[j]]);
                l->SetGraphicsRoot32BitConstant(step.layout ? rootTables : 0, x - step.correction, 0);
            },
#else
            [&](unsigned v) { l->SetPipelineState(graphics[v].Get()); },
            [&](unsigned x) { l->SetGraphicsRoot32BitConstant(0, x, 0); },
#endif
            [&](unsigned base, unsigned n) {
#ifdef PROBE_ROOTS
                ++drawIndex;
#endif
#ifdef PROBE_ADDRESSES
                // Interleave CPU lookups with the same indexed draws in all cases.
                for (unsigned j = 0; j < 3 && cursor < addressCount; ++j, ++cursor) {
                    auto& a = addresses[cursor % resourceCount];
                    if (state.lookup == ScaleState::Lookup::Always ||
                        (state.lookup == ScaleState::Lookup::FirstUse && cursor < resourceCount)) {
                        a.value = a.buffer->GetGPUVirtualAddress();
                        ++queries;
                    }
                    sum += a.value;
                }
#endif
                l->DrawIndexedInstanced(n, 1, base, 0, 0);
            });
#ifdef PROBE_ADDRESSES
        unsigned expected = state.lookup == ScaleState::Lookup::Always ? addressCount :
                            state.lookup == ScaleState::Lookup::FirstUse ? resourceCount : 0;
        REQUIRE(cursor == addressCount && sum == expectedSum && queries == expected);
#ifdef PROBE_ROOTS
        REQUIRE(drawIndex == mixDraws);
#endif
#endif
#else
        for (unsigned j = first; j < first + count; ++j) {
            float h = float(tiles / draws);
            D3D12_VIEWPORT viewport{0, j * h, float(lanes), h, 0, 1};
#ifdef PROBE_BUNDLES
            if (pack) {
                // D3D12 permits viewport changes only on the parent.
                l->RSSetViewports(1, &viewport);
                l->ExecuteBundle(bundles[j].Get());
                continue;
            }
#endif
            unsigned variant = alternate && (j & 1);
            l->SetPipelineState(graphics[variant].Get());
            l->SetGraphicsRoot32BitConstant(0, seed - 7 * variant, 0);
            l->RSSetViewports(1, &viewport);
            l->DrawInstanced(3, 1, 0, 0);
        }
#endif
        if (last) {
            D3D12_RESOURCE_BARRIER b{};
            b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            b.Transition.pResource = color.Get();
            b.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
            b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            l->ResourceBarrier(1, &b);
            D3D12_TEXTURE_COPY_LOCATION src{}, dest{};
            src.pResource = color.Get();
            src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
            dest.pResource = readback.Get();
            dest.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
            dest.PlacedFootprint.Footprint = {DXGI_FORMAT_R32_UINT, lanes, tiles, 1, lanes * 4};
            l->CopyTextureRegion(&dest, 0, 0, 0, &src, nullptr);
            std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
            l->ResourceBarrier(1, &b);
        }
        DX_OK(l->Close());
    }
