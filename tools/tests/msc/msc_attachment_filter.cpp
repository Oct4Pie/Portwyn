// SPDX-License-Identifier: MIT
// A Vulkan 1.2 device without maintenance4, as recorded by Outskirts.
#include "volk.h"
#include "fossilize_feature_filter.hpp"
#include <cassert>

int main() {
    Fossilize::FeatureFilter filter;
    VkPhysicalDeviceFeatures2 features{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
    VkPhysicalDeviceProperties2 props{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2};
    assert(filter.init(VK_API_VERSION_1_2, nullptr, 0, &features, &props));

    VkAttachmentDescription2 depth{VK_STRUCTURE_TYPE_ATTACHMENT_DESCRIPTION_2};
    depth.format = VK_FORMAT_D32_SFLOAT;
    depth.samples = VK_SAMPLE_COUNT_1_BIT;
    depth.initialLayout = depth.finalLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    VkAttachmentReference2 ref{VK_STRUCTURE_TYPE_ATTACHMENT_REFERENCE_2};
    ref.layout = depth.finalLayout;
    VkSubpassDescription2 sub{VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_2};
    sub.pDepthStencilAttachment = &ref;
    VkRenderPassCreateInfo2 pass{VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO_2};
    pass.subpassCount = pass.attachmentCount = 1;
    pass.pSubpasses = &sub;
    pass.pAttachments = &depth;
    assert(filter.render_pass2_is_supported(&pass));

    sub.pDepthStencilAttachment = nullptr;
    sub.pInputAttachments = &ref;
    sub.inputAttachmentCount = 1;
    ref.layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    assert(!filter.render_pass2_is_supported(&pass));
    ref.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
    assert(filter.render_pass2_is_supported(&pass));
}
