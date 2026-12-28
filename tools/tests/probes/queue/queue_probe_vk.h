// SPDX-License-Identifier: MIT
#include <vulkan/vulkan.h>
#include <cstring>
#include "probe_spv.h"
#ifdef PROBE_PACK
#include "vert_spv.h"
#include "frag_spv.h"
#endif
#define VK_OK(x) REQUIRE((x) == VK_SUCCESS)

struct Backend {
    const char *name = "vulkan";
    VkInstance instance{};
    VkDevice dev{};
    VkQueue queue{};
    VkCommandPool pool{};
    VkCommandBuffer cmd[tiles]{};
#ifdef PROBE_PACK
    bool pack = false;
    VkCommandBuffer secondary[tiles]{};
#include "queue_shapes_vk.inc"
#endif
    VkFence fence{};
#ifdef PROBE_TIMESTAMPS
    VkQueryPool timings{};
    double tickNs{};
    double elapsed() {
        uint64_t ticks[2]{};
        VK_OK(vkGetQueryPoolResults(dev, timings, 0, 2, sizeof(ticks), ticks, sizeof(uint64_t),
                                    VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
        REQUIRE(ticks[1] >= ticks[0]);
        return (ticks[1] - ticks[0]) * tickNs * .001;
    }
#endif
    VkDescriptorSetLayout setLayout{};
    VkPipelineLayout layout{};
    VkPipeline pipeline{};
    VkDescriptorPool descriptors{};
    VkDescriptorSet set{};
    VkBuffer out{};
    VkDeviceMemory mem{};
    void *map{};

    explicit Backend(bool dynamicRendering = false) {
        VkApplicationInfo app{VK_STRUCTURE_TYPE_APPLICATION_INFO};
        app.apiVersion = dynamicRendering ? VK_API_VERSION_1_3 : VK_API_VERSION_1_2;
        VkInstanceCreateInfo ic{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
        ic.pApplicationInfo = &app;
#ifdef __APPLE__
        const char *portability = VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME;
        ic.flags = VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR;
        ic.enabledExtensionCount = 1;
        ic.ppEnabledExtensionNames = &portability;
#endif
        VK_OK(vkCreateInstance(&ic, nullptr, &instance));
        uint32_t n = 1;
        VkPhysicalDevice phy{};
        VK_OK(vkEnumeratePhysicalDevices(instance, &n, &phy));
        REQUIRE(n == 1);
        VkPhysicalDeviceDriverProperties driver{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
        VkPhysicalDeviceProperties2 props{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2};
        props.pNext = &driver;
        vkGetPhysicalDeviceProperties2(phy, &props);
        std::fprintf(stderr, "GPU=%s driver=%s %s\n", props.properties.deviceName,
                     driver.driverName, driver.driverInfo);
        REQUIRE(props.properties.deviceType != VK_PHYSICAL_DEVICE_TYPE_CPU);
        REQUIRE(props.properties.apiVersion >= app.apiVersion);
#ifdef __APPLE__
        REQUIRE(driver.driverID == VK_DRIVER_ID_MESA_KOSMICKRISP);
#endif
        vkGetPhysicalDeviceQueueFamilyProperties(phy, &n, nullptr);
        std::vector<VkQueueFamilyProperties> q(n);
        vkGetPhysicalDeviceQueueFamilyProperties(phy, &n, q.data());
        unsigned family = 0;
        unsigned required = VK_QUEUE_COMPUTE_BIT;
#ifdef PROBE_PACK
        required |= VK_QUEUE_GRAPHICS_BIT;
#endif
        while (family < n && (q[family].queueFlags & required) != required) ++family;
        REQUIRE(family < n);
        float priority = 1;
        VkDeviceQueueCreateInfo qc{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
        qc.queueFamilyIndex = family;
        qc.queueCount = 1;
        qc.pQueuePriorities = &priority;
        VkDeviceCreateInfo dc{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
#ifdef PROBE_HANDOFF
        VkPhysicalDeviceTimelineSemaphoreFeatures timeline{
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES};
        VkPhysicalDeviceFeatures2 features{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
        features.pNext = &timeline;
        vkGetPhysicalDeviceFeatures2(phy, &features);
        REQUIRE(timeline.timelineSemaphore && !dynamicRendering);
        dc.pNext = &timeline;
#endif
        VkPhysicalDeviceDynamicRenderingFeatures rendering{
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES};
        if (dynamicRendering) {
            rendering.dynamicRendering = VK_TRUE;
            dc.pNext = &rendering;
        }
        dc.queueCreateInfoCount = 1;
        dc.pQueueCreateInfos = &qc;
        VK_OK(vkCreateDevice(phy, &dc, nullptr, &dev));
        vkGetDeviceQueue(dev, family, 0, &queue);
#ifdef PROBE_TIMESTAMPS
        REQUIRE(q[family].timestampValidBits == 64);
        tickNs = props.properties.limits.timestampPeriod;
        VkQueryPoolCreateInfo tc{VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO};
        tc.queryType = VK_QUERY_TYPE_TIMESTAMP;
        tc.queryCount = 2;
        VK_OK(vkCreateQueryPool(dev, &tc, nullptr, &timings));
#endif
        VkCommandPoolCreateInfo pc{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
        pc.queueFamilyIndex = family;
        VK_OK(vkCreateCommandPool(dev, &pc, nullptr, &pool));
        VkCommandBufferAllocateInfo ca{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
        ca.commandPool = pool;
        ca.commandBufferCount = tiles;
        VK_OK(vkAllocateCommandBuffers(dev, &ca, cmd));
#ifdef PROBE_PACK
        ca.level = VK_COMMAND_BUFFER_LEVEL_SECONDARY;
        VK_OK(vkAllocateCommandBuffers(dev, &ca, secondary));
#endif
        VkFenceCreateInfo fc{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
        VK_OK(vkCreateFence(dev, &fc, nullptr, &fence));

        VkBufferCreateInfo bc{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        bc.size = words * sizeof(uint32_t);
        bc.usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
#ifdef PROBE_PACK
        bc.usage |= VK_BUFFER_USAGE_TRANSFER_DST_BIT;
#endif
        VK_OK(vkCreateBuffer(dev, &bc, nullptr, &out));
        VkMemoryRequirements req;
        vkGetBufferMemoryRequirements(dev, out, &req);
        VkPhysicalDeviceMemoryProperties mp;
        vkGetPhysicalDeviceMemoryProperties(phy, &mp);
        VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        alloc.allocationSize = req.size;
        constexpr auto flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        unsigned m = 0;
        while (m < mp.memoryTypeCount && (!(req.memoryTypeBits & (1u << m)) ||
               (mp.memoryTypes[m].propertyFlags & flags) != flags)) ++m;
        REQUIRE(m < mp.memoryTypeCount);
        alloc.memoryTypeIndex = m;
        VK_OK(vkAllocateMemory(dev, &alloc, nullptr, &mem));
        VK_OK(vkBindBufferMemory(dev, out, mem, 0));
        VK_OK(vkMapMemory(dev, mem, 0, bc.size, 0, &map));

        VkDescriptorSetLayoutBinding binding{0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, nullptr};
        VkDescriptorSetLayoutCreateInfo sc{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO};
        sc.bindingCount = 1;
        sc.pBindings = &binding;
        VK_OK(vkCreateDescriptorSetLayout(dev, &sc, nullptr, &setLayout));
        VkDescriptorPoolSize size{binding.descriptorType, 1};
        VkDescriptorPoolCreateInfo dp{VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO};
        dp.maxSets = dp.poolSizeCount = 1;
        dp.pPoolSizes = &size;
        VK_OK(vkCreateDescriptorPool(dev, &dp, nullptr, &descriptors));
        VkDescriptorSetAllocateInfo sa{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO};
        sa.descriptorPool = descriptors;
        sa.descriptorSetCount = 1;
        sa.pSetLayouts = &setLayout;
        VK_OK(vkAllocateDescriptorSets(dev, &sa, &set));
        VkDescriptorBufferInfo buffer{out, 0, bc.size};
        VkWriteDescriptorSet write{VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET};
        write.dstSet = set;
        write.descriptorCount = 1;
        write.descriptorType = binding.descriptorType;
        write.pBufferInfo = &buffer;
        vkUpdateDescriptorSets(dev, 1, &write, 0, nullptr);

        VkPushConstantRange range{VK_SHADER_STAGE_COMPUTE_BIT, 0, 12};
        VkPipelineLayoutCreateInfo lc{VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
        lc.setLayoutCount = lc.pushConstantRangeCount = 1;
        lc.pSetLayouts = &setLayout;
        lc.pPushConstantRanges = &range;
        VK_OK(vkCreatePipelineLayout(dev, &lc, nullptr, &layout));
        VkShaderModuleCreateInfo mc{VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
        mc.codeSize = sizeof(probe_spv);
        mc.pCode = probe_spv;
        VkComputePipelineCreateInfo ci{VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO};
        ci.layout = layout;
        ci.stage.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
        ci.stage.stage = VK_SHADER_STAGE_COMPUTE_BIT;
        ci.stage.pName = "main";
        VK_OK(vkCreateShaderModule(dev, &mc, nullptr, &ci.stage.module));
        VK_OK(vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &ci, nullptr, &pipeline));
        vkDestroyShaderModule(dev, ci.stage.module, nullptr);
#ifdef PROBE_PACK
        createGraphics(mp, dynamicRendering);
#endif
    }

    void reset() { VK_OK(vkResetCommandPool(dev, pool, 0)); }

    void record(unsigned i, unsigned first, unsigned count, unsigned seed, unsigned rounds, bool last) {
        auto c = cmd[i];
        VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
#ifndef PROBE_HANDOFF
        bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
#endif
#ifdef PROBE_PACK
        VkCommandBufferInheritanceInfo inheritance{VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO};
        if (pack) {
            c = secondary[i];
            bi.pInheritanceInfo = &inheritance;
        }
#endif
        VK_OK(vkBeginCommandBuffer(c, &bi));
#ifdef PROBE_TIMESTAMPS
        if (!i) {
            vkCmdResetQueryPool(c, timings, 0, 2);
            vkCmdWriteTimestamp(c, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, timings, 0);
        }
#endif
        vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
        vkCmdBindDescriptorSets(c, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, nullptr);
        for (unsigned j = first; j < first + count; ++j) {
            uint32_t params[] = {j * lanes, seed, rounds};
            vkCmdPushConstants(c, layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(params), params);
            vkCmdDispatch(c, 1, 1, 1);
        }
        if (last) {
#ifdef PROBE_TIMESTAMPS
            vkCmdWriteTimestamp(c, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, timings, 1);
#endif
            VkMemoryBarrier b{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
            b.srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT;
            b.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
            vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                                 0, 1, &b, 0, nullptr, 0, nullptr);
        }
        VK_OK(vkEndCommandBuffer(c));
#ifdef PROBE_PACK
        // Preserve independent recording and pay the replay cost inside the timer.
        if (pack && last) {
            bi.pInheritanceInfo = nullptr;
            VK_OK(vkBeginCommandBuffer(cmd[0], &bi));
            vkCmdExecuteCommands(cmd[0], i + 1, secondary);
            VK_OK(vkEndCommandBuffer(cmd[0]));
        }
#endif
    }

    void submit(unsigned i, bool drain, unsigned count = 1) {
        VkSubmitInfo s{VK_STRUCTURE_TYPE_SUBMIT_INFO};
        s.commandBufferCount = count;
#ifdef PROBE_PACK
        if (pack) {
            REQUIRE(i == 0 && count == tiles);
            s.commandBufferCount = 1;
        }
#endif
        s.pCommandBuffers = &cmd[i];
        VK_OK(vkQueueSubmit(queue, 1, &s, drain ? fence : VK_NULL_HANDLE));
    }

    void wait() {
        VK_OK(vkWaitForFences(dev, 1, &fence, VK_TRUE, 10000000000ull));
        VK_OK(vkResetFences(dev, 1, &fence));
    }

    const uint32_t *read() { return static_cast<const uint32_t *>(map); }
    ~Backend() {
        vkUnmapMemory(dev, mem);
        vkDestroyCommandPool(dev, pool, nullptr);
#ifdef PROBE_PACK
        destroyGraphics();
#endif
#ifdef PROBE_TIMESTAMPS
        vkDestroyQueryPool(dev, timings, nullptr);
#endif
        vkDestroyFence(dev, fence, nullptr);
        vkDestroyPipeline(dev, pipeline, nullptr);
        vkDestroyPipelineLayout(dev, layout, nullptr);
        vkDestroyDescriptorPool(dev, descriptors, nullptr);
        vkDestroyDescriptorSetLayout(dev, setLayout, nullptr);
        vkDestroyBuffer(dev, out, nullptr);
        vkFreeMemory(dev, mem, nullptr);
        vkDestroyDevice(dev, nullptr);
        vkDestroyInstance(instance, nullptr);
    }
};
