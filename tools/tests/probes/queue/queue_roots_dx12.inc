// SPDX-License-Identifier: MIT
// Backend members for QueueMixRoots. All descriptors are immutable during trials.
    decltype(rootPlans()) plans = rootPlans();
    ComPtr<ID3D12RootSignature> layouts[2];
    ComPtr<ID3D12PipelineState> variants[2][2];
    ComPtr<ID3D12DescriptorHeap> cbvHeap;
    ComPtr<ID3D12Resource> uniforms;
    D3D12_GPU_DESCRIPTOR_HANDLE handles[rootTables * tableSlots]{};

    void createRoots(D3D12_GRAPHICS_PIPELINE_STATE_DESC pipelineDesc, D3D12_ROOT_PARAMETER constant) {
        D3D12_DESCRIPTOR_HEAP_DESC hd{};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = rootTables * tableSlots;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        DX_OK(dev->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&cbvHeap)));
        D3D12_HEAP_PROPERTIES upload{};
        upload.Type = D3D12_HEAP_TYPE_UPLOAD;
        upload.CreationNodeMask = upload.VisibleNodeMask = 1;
        D3D12_RESOURCE_DESC d{};
        constexpr UINT bytes = D3D12_CONSTANT_BUFFER_DATA_PLACEMENT_ALIGNMENT;
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = hd.NumDescriptors * bytes;
        d.Height = d.DepthOrArraySize = d.MipLevels = d.SampleDesc.Count = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        DX_OK(dev->CreateCommittedResource(&upload, D3D12_HEAP_FLAG_NONE, &d,
            D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&uniforms)));
        void *data;
        DX_OK(uniforms->Map(0, nullptr, &data));
        auto cpu = cbvHeap->GetCPUDescriptorHandleForHeapStart();
        auto gpu = cbvHeap->GetGPUDescriptorHandleForHeapStart();
        auto stride = dev->GetDescriptorHandleIncrementSize(hd.Type);
        auto address = uniforms->GetGPUVirtualAddress();
        for (unsigned j = 0; j < hd.NumDescriptors; ++j) {
            static_cast<uint32_t *>(data)[j * bytes / 4] = uniformValue(j);
            D3D12_CONSTANT_BUFFER_VIEW_DESC cb{address + j * bytes, bytes};
            dev->CreateConstantBufferView(&cb, cpu);
            handles[j] = gpu;
            cpu.ptr += stride;
            gpu.ptr += stride;
        }
        uniforms->Unmap(0, nullptr);

        for (unsigned layout = 0; layout < 2; ++layout) {
            D3D12_DESCRIPTOR_RANGE ranges[rootTables]{};
            D3D12_ROOT_PARAMETER params[rootTables + 1]{};
            params[layout ? rootTables : 0] = constant;
            for (unsigned j = 0; j < rootTables; ++j) {
                ranges[j] = {D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 1, 1 + j, 0, 0};
                auto& table = params[layout ? j : j + 1];
                table.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
                table.DescriptorTable = {1, &ranges[j]};
                table.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            }
            D3D12_ROOT_SIGNATURE_DESC rs{};
            rs.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
            rs.NumParameters = rootTables + 1;
            rs.pParameters = params;
            ComPtr<ID3DBlob> sig;
            DX_OK(D3D12SerializeRootSignature(&rs, D3D_ROOT_SIGNATURE_VERSION_1, &sig, nullptr));
            DX_OK(dev->CreateRootSignature(0, sig->GetBufferPointer(), sig->GetBufferSize(),
                IID_PPV_ARGS(&layouts[layout])));
            pipelineDesc.pRootSignature = layouts[layout].Get();
            pipelineDesc.PS = {ps_dxil, sizeof(ps_dxil)};
            DX_OK(dev->CreateGraphicsPipelineState(&pipelineDesc, IID_PPV_ARGS(&variants[layout][0])));
            pipelineDesc.PS = {alternate_dxil, sizeof(alternate_dxil)};
            DX_OK(dev->CreateGraphicsPipelineState(&pipelineDesc, IID_PPV_ARGS(&variants[layout][1])));
        }
    }
