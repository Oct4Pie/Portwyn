// SPDX-License-Identifier: MIT
// Inside Backend. Keep the same attachment, pipeline and 32 disjoint strips
// while changing primary count, secondary recording and render pass count.
    VkImage image{};
    VkDeviceMemory pixels{};
    VkImageView view{};
    VkRenderPass pass{};
    VkFramebuffer fb{};
    VkPipeline graphics{};
#ifdef PROBE_SCALE
    ScaleState state;
    VkPipeline alternate{};
    VkBuffer indices{};
    VkDeviceMemory indexMem{};
#endif
    VkPipelineLayout drawLayout{};
    static constexpr VkImageSubresourceRange colorRange{VK_IMAGE_ASPECT_COLOR_BIT,0,1,0,1};

    void createGraphics(const VkPhysicalDeviceMemoryProperties& mp, bool dynamicRendering) {
#ifdef PROBE_SCALE
        VkBufferCreateInfo bc{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        bc.size = indexBytes;
        bc.usage = VK_BUFFER_USAGE_INDEX_BUFFER_BIT;
        VK_OK(vkCreateBuffer(dev, &bc, nullptr, &indices));
        VkMemoryRequirements ir;
        vkGetBufferMemoryRequirements(dev, indices, &ir);
        VkMemoryAllocateInfo ai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        ai.allocationSize = ir.size;
        constexpr auto flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        while (ai.memoryTypeIndex < mp.memoryTypeCount &&
               (!(ir.memoryTypeBits & (1u << ai.memoryTypeIndex)) ||
                (mp.memoryTypes[ai.memoryTypeIndex].propertyFlags & flags) != flags))
            ++ai.memoryTypeIndex;
        REQUIRE(ai.memoryTypeIndex < mp.memoryTypeCount);
        VK_OK(vkAllocateMemory(dev, &ai, nullptr, &indexMem));
        VK_OK(vkBindBufferMemory(dev, indices, indexMem, 0));
        void *data;
        VK_OK(vkMapMemory(dev, indexMem, 0, indexBytes, 0, &data));
        fillIndices(data);
        vkUnmapMemory(dev, indexMem);
#endif
        VkImageCreateInfo ic{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
        ic.imageType = VK_IMAGE_TYPE_2D;
        ic.format = VK_FORMAT_R32_UINT;
        ic.extent = {lanes,tiles,1};
        ic.mipLevels = ic.arrayLayers = 1;
        ic.samples = VK_SAMPLE_COUNT_1_BIT;
        ic.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        VK_OK(vkCreateImage(dev, &ic, nullptr, &image));
        VkMemoryRequirements req;
        vkGetImageMemoryRequirements(dev, image, &req);
        VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        alloc.allocationSize = req.size;
        while (alloc.memoryTypeIndex < mp.memoryTypeCount &&
               !(req.memoryTypeBits & (1u << alloc.memoryTypeIndex))) ++alloc.memoryTypeIndex;
        REQUIRE(alloc.memoryTypeIndex < mp.memoryTypeCount);
        VK_OK(vkAllocateMemory(dev, &alloc, nullptr, &pixels));
        VK_OK(vkBindImageMemory(dev, image, pixels, 0));
        VkImageViewCreateInfo vc{VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
        vc.image = image;
        vc.viewType = VK_IMAGE_VIEW_TYPE_2D;
        vc.format = ic.format;
        vc.subresourceRange = colorRange;
        VK_OK(vkCreateImageView(dev, &vc, nullptr, &view));

        VkAttachmentDescription desc{};
        desc.format = ic.format;
        desc.samples = ic.samples;
        desc.loadOp = VK_ATTACHMENT_LOAD_OP_LOAD;
        desc.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
        desc.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
        desc.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
        desc.initialLayout = desc.finalLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        VkAttachmentReference ref{0,desc.initialLayout};
        VkSubpassDescription sub{};
        sub.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
        sub.colorAttachmentCount = 1;
        sub.pColorAttachments = &ref;
        VkSubpassDependency dep{};
        dep.srcSubpass = VK_SUBPASS_EXTERNAL;
        dep.srcStageMask = dep.dstStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
        dep.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        dep.dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        VkRenderPassCreateInfo rp{VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO};
        rp.attachmentCount = rp.subpassCount = rp.dependencyCount = 1;
        rp.pAttachments = &desc;
        rp.pSubpasses = &sub;
        rp.pDependencies = &dep;
        VK_OK(vkCreateRenderPass(dev, &rp, nullptr, &pass));
        VkFramebufferCreateInfo fc{VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO};
        fc.renderPass = pass;
        fc.attachmentCount = fc.layers = 1;
        fc.pAttachments = &view;
        fc.width = lanes;
        fc.height = tiles;
        VK_OK(vkCreateFramebuffer(dev, &fc, nullptr, &fb));
        VkPushConstantRange range{VK_SHADER_STAGE_FRAGMENT_BIT,0,4};
        VkPipelineLayoutCreateInfo lc{VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
        lc.pushConstantRangeCount = 1;
        lc.pPushConstantRanges = &range;
        VK_OK(vkCreatePipelineLayout(dev, &lc, nullptr, &drawLayout));
        VkPipelineShaderStageCreateInfo stages[2]{};
        for (unsigned i=0; i<2; ++i) {
            VkShaderModuleCreateInfo mc{VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
            mc.codeSize = i ? sizeof(frag_spv) : sizeof(vert_spv);
            mc.pCode = i ? frag_spv : vert_spv;
            stages[i].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
            stages[i].stage = i ? VK_SHADER_STAGE_FRAGMENT_BIT : VK_SHADER_STAGE_VERTEX_BIT;
            stages[i].pName = "main";
            VK_OK(vkCreateShaderModule(dev, &mc, nullptr, &stages[i].module));
        }
        VkPipelineVertexInputStateCreateInfo vertex{VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        VkPipelineInputAssemblyStateCreateInfo ia{VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
        ia.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
        VkRect2D scissor{{0,0},{lanes,tiles}};
        VkPipelineViewportStateCreateInfo vp{VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
        vp.viewportCount = vp.scissorCount = 1;
        vp.pScissors = &scissor;
        VkDynamicState viewport = VK_DYNAMIC_STATE_VIEWPORT;
        VkPipelineDynamicStateCreateInfo dyn{VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO};
        dyn.dynamicStateCount = 1;
        dyn.pDynamicStates = &viewport;
        VkPipelineRasterizationStateCreateInfo rs{VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
        rs.lineWidth = 1;
        VkPipelineMultisampleStateCreateInfo ms{VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
        ms.rasterizationSamples = ic.samples;
        VkPipelineColorBlendAttachmentState color{};
        color.colorWriteMask = VK_COLOR_COMPONENT_R_BIT;
        VkPipelineColorBlendStateCreateInfo blend{VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
        blend.attachmentCount = 1;
        blend.pAttachments = &color;
        VkGraphicsPipelineCreateInfo ci{VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
        ci.stageCount = 2;
        ci.pStages = stages;
        ci.pVertexInputState = &vertex;
        ci.pInputAssemblyState = &ia;
        ci.pViewportState = &vp;
        ci.pRasterizationState = &rs;
        ci.pMultisampleState = &ms;
        ci.pColorBlendState = &blend;
        ci.pDynamicState = &dyn;
        ci.layout = drawLayout;
        ci.renderPass = pass;
        VkPipelineRenderingCreateInfo rendering{VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
        if (dynamicRendering) {
            rendering.colorAttachmentCount = 1;
            rendering.pColorAttachmentFormats = &ic.format;
            ci.renderPass = VK_NULL_HANDLE;
            ci.pNext = &rendering;
        }
        VK_OK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &ci, nullptr, &graphics));
#ifdef PROBE_SCALE
        uint32_t offset = 7;
        VkSpecializationMapEntry entry{0, 0, sizeof(offset)};
        VkSpecializationInfo spec{1, &entry, sizeof(offset), &offset};
        stages[1].pSpecializationInfo = &spec;
        VK_OK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &ci, nullptr, &alternate));
#endif
        for (auto& stage : stages) vkDestroyShaderModule(dev, stage.module, nullptr);
    }

    void recordDraw(unsigned i, unsigned count, unsigned seed, unsigned passes, bool last) {
        VkCommandBufferBeginInfo start{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        start.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
#ifndef PROBE_SCALE
        auto strip = [&](VkCommandBuffer c, unsigned row) {
            VkViewport viewport{0,float(row),float(lanes),1,0,1};
            vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS, graphics);
            vkCmdPushConstants(c, drawLayout, VK_SHADER_STAGE_FRAGMENT_BIT, 0, 4, &seed);
            vkCmdSetViewport(c, 0, 1, &viewport);
            vkCmdDraw(c, 3, 1, 0, 0);
        };
        if (pack) {
            VkCommandBufferInheritanceInfo info{VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO};
            info.renderPass = pass;
            info.framebuffer = fb;
            auto child = start;
            child.flags |= VK_COMMAND_BUFFER_USAGE_RENDER_PASS_CONTINUE_BIT;
            child.pInheritanceInfo = &info;
            VK_OK(vkBeginCommandBuffer(secondary[i], &child));
            strip(secondary[i], i);
            VK_OK(vkEndCommandBuffer(secondary[i]));
            if (!last) return;
        }
#endif
        auto c = cmd[pack ? 0 : i];
        VK_OK(vkBeginCommandBuffer(c, &start));
        VkImageMemoryBarrier barrier{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        barrier.image = image;
        barrier.subresourceRange = colorRange;
        barrier.newLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        barrier.dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_COLOR_ATTACHMENT_READ_BIT;
        if (!i || pack)
            vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                                 0, 0, nullptr, 0, nullptr, 1, &barrier);
        VkRenderPassBeginInfo begin{VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO};
        begin.renderPass = pass;
        begin.framebuffer = fb;
        begin.renderArea.extent = {lanes,tiles};
#ifdef PROBE_SCALE
        REQUIRE(!pack && passes == 1);
        vkCmdBeginRenderPass(c, &begin, VK_SUBPASS_CONTENTS_INLINE);
        VkViewport viewport{0,0,float(lanes),float(tiles),0,1};
        vkCmdSetViewport(c, 0, 1, &viewport);
        vkCmdBindIndexBuffer(c, indices, 0, VK_INDEX_TYPE_UINT32);
        state.encode(count, seed,
            [&](unsigned v) { vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_GRAPHICS, v ? alternate : graphics); },
            [&](unsigned x) { vkCmdPushConstants(c, drawLayout, VK_SHADER_STAGE_FRAGMENT_BIT, 0, 4, &x); },
            [&](unsigned base, unsigned n) { vkCmdDrawIndexed(c, n, 1, base, 0, 0); });
        vkCmdEndRenderPass(c);
#else
        unsigned rows = pack ? tiles : count;
        unsigned perPass = tiles / passes;
        for (unsigned j = 0; j < rows; j += perPass) {
            vkCmdBeginRenderPass(c, &begin, pack ? VK_SUBPASS_CONTENTS_SECONDARY_COMMAND_BUFFERS : VK_SUBPASS_CONTENTS_INLINE);
            if (pack) vkCmdExecuteCommands(c, perPass, secondary + j);
            else for (unsigned k = 0; k < perPass; ++k) strip(c, i*count + j + k);
            vkCmdEndRenderPass(c);
        }
#endif
        if (last) {
            barrier.oldLayout = barrier.newLayout;
            barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
            barrier.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
            barrier.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
            vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                                 0, 0, nullptr, 0, nullptr, 1, &barrier);
            VkBufferImageCopy copy{};
            copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT,0,0,1};
            copy.imageExtent = {lanes,tiles,1};
            vkCmdCopyImageToBuffer(c, image, barrier.newLayout, out, 1, &copy);
            VkMemoryBarrier host{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
            host.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
            host.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
            vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                                 0, 1, &host, 0, nullptr, 0, nullptr);
        }
        VK_OK(vkEndCommandBuffer(c));
    }

    void destroyGraphics() {
#ifdef PROBE_SCALE
        vkDestroyPipeline(dev, alternate, nullptr);
        vkDestroyBuffer(dev, indices, nullptr);
        vkFreeMemory(dev, indexMem, nullptr);
#endif
        vkDestroyPipeline(dev, graphics, nullptr);
        vkDestroyPipelineLayout(dev, drawLayout, nullptr);
        vkDestroyFramebuffer(dev, fb, nullptr);
        vkDestroyRenderPass(dev, pass, nullptr);
        vkDestroyImageView(dev, view, nullptr);
        vkDestroyImage(dev, image, nullptr);
        vkFreeMemory(dev, pixels, nullptr);
    }
