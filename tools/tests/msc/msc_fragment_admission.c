/* SPDX-License-Identifier: MIT
 * Output check for MSC fragment admission (patch 0216).
 *
 *   msc-fragment-admission retype   vert.spv retype.frag.spv
 *   msc-fragment-admission sample   vert.spv sample.frag.spv
 *   msc-fragment-admission reuse    vert.spv sample.frag.spv
 *
 * retype: a float4 output written to an R32_UINT attachment (Vulkan leaves the
 * values undefined; the MSL path stores the float bits). sample: 2x MSAA with
 * sampleShadingEnable, SampleId and FragCoord, dynamic primitive topology
 * (static strip, drawn as a list) and pipelineStatisticsQuery enabled, as
 * VKD3D-Proton creates them. The raw pixels go to stdout as hex so that runs
 * with PORTWYN_KK_SHADER_COMPILER=msl and =msc can be compared byte for byte.
 */
#include <vulkan/vulkan.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(call) do { VkResult r_ = (call); if (r_ != VK_SUCCESS) { \
   fprintf(stderr, "%s: %d\n", #call, r_); exit(1); } } while (0)
enum { W = 16, H = 16 };

static VkDevice dev;
static VkPhysicalDevice phys;

static uint32_t *read_file(const char *path, size_t *size) {
   FILE *f = fopen(path, "rb");
   if (!f) { perror(path); exit(1); }
   fseek(f, 0, SEEK_END); *size = (size_t)ftell(f); fseek(f, 0, SEEK_SET);
   uint32_t *data = malloc(*size);
   if (!data || fread(data, 1, *size, f) != *size) exit(1);
   fclose(f);
   return data;
}

static VkShaderModule module(const char *path) {
   size_t size; uint32_t *code = read_file(path, &size);
   VkShaderModuleCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .codeSize = size, .pCode = code};
   VkShaderModule m; CHECK(vkCreateShaderModule(dev, &ci, NULL, &m)); free(code);
   return m;
}

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags want) {
   VkPhysicalDeviceMemoryProperties p; vkGetPhysicalDeviceMemoryProperties(phys, &p);
   for (uint32_t i = 0; i < p.memoryTypeCount; i++)
      if ((bits & (1u << i)) && (p.memoryTypes[i].propertyFlags & want) == want) return i;
   exit(1);
}

static VkImage image(VkFormat format, VkSampleCountFlagBits samples, VkImageUsageFlags usage,
                     VkImageView *view) {
   VkImageCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
      .imageType = VK_IMAGE_TYPE_2D, .format = format, .extent = {W, H, 1}, .mipLevels = 1,
      .arrayLayers = 1, .samples = samples, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage};
   VkImage img; CHECK(vkCreateImage(dev, &ci, NULL, &img));
   VkMemoryRequirements req; vkGetImageMemoryRequirements(dev, img, &req);
   VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
      .allocationSize = req.size,
      .memoryTypeIndex = memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
   VkDeviceMemory mem; CHECK(vkAllocateMemory(dev, &ai, NULL, &mem));
   CHECK(vkBindImageMemory(dev, img, mem, 0));
   VkImageViewCreateInfo vi = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = img,
      .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
      .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
   CHECK(vkCreateImageView(dev, &vi, NULL, view));
   return img;
}

static void barrier(VkCommandBuffer cb, VkImage img, VkImageLayout from, VkImageLayout to,
                    VkAccessFlags src, VkAccessFlags dst, VkPipelineStageFlags s, VkPipelineStageFlags d) {
   VkImageMemoryBarrier b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = src,
      .dstAccessMask = dst, .oldLayout = from, .newLayout = to,
      .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
      .image = img, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
   vkCmdPipelineBarrier(cb, s, d, 0, 0, NULL, 0, NULL, 1, &b);
}

int main(int argc, char **argv) {
   if (argc != 4 || (strcmp(argv[1], "retype") && strcmp(argv[1], "sample") && strcmp(argv[1], "reuse"))) {
      fprintf(stderr, "usage: %s retype|sample|reuse vert.spv frag.spv\n", argv[0]);
      return 2;
   }
   const bool reuse = !strcmp(argv[1], "reuse");
   const bool sample = reuse || !strcmp(argv[1], "sample");
   VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
   const char *portability = VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME;
   VkInstanceCreateInfo ici = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
      .flags = VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR, .enabledExtensionCount = 1,
      .ppEnabledExtensionNames = &portability};
   VkInstance inst; CHECK(vkCreateInstance(&ici, NULL, &inst));
   uint32_t n = 1; CHECK(vkEnumeratePhysicalDevices(inst, &n, &phys) < 0 ? VK_ERROR_UNKNOWN : VK_SUCCESS);
   VkPhysicalDeviceProperties props; vkGetPhysicalDeviceProperties(phys, &props);
   fprintf(stderr, "device %s\n", props.deviceName);

   float priority = 1;
   VkDeviceQueueCreateInfo qci = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
      .queueFamilyIndex = 0, .queueCount = 1, .pQueuePriorities = &priority};
   VkPhysicalDeviceVulkan13Features f13 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
      .dynamicRendering = VK_TRUE};
   VkPhysicalDeviceFeatures2 f2 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f13,
      .features = {.sampleRateShading = VK_TRUE, .pipelineStatisticsQuery = VK_TRUE}};
   VkDeviceCreateInfo dci = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &f2,
      .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci};
   const char *ext = VK_EXT_DYNAMIC_RENDERING_UNUSED_ATTACHMENTS_EXTENSION_NAME;
   VkPhysicalDeviceDynamicRenderingUnusedAttachmentsFeaturesEXT unused = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_UNUSED_ATTACHMENTS_FEATURES_EXT,
      .dynamicRenderingUnusedAttachments = VK_TRUE};
   if (reuse) {
      f13.pNext = &unused;
      dci.enabledExtensionCount = 1;
      dci.ppEnabledExtensionNames = &ext;
   }
   CHECK(vkCreateDevice(phys, &dci, NULL, &dev));
   VkQueue queue; vkGetDeviceQueue(dev, 0, 0, &queue);

   const VkFormat format = sample ? VK_FORMAT_R8G8B8A8_UNORM : VK_FORMAT_R32_UINT;
   const VkSampleCountFlagBits samples = sample ? VK_SAMPLE_COUNT_2_BIT : VK_SAMPLE_COUNT_1_BIT;
   VkImageView target_view, resolve_view = VK_NULL_HANDLE;
   VkImage target = image(format, samples, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                          (sample && !reuse ? 0 : VK_IMAGE_USAGE_TRANSFER_SRC_BIT), &target_view);
   VkImage resolve = sample ? image(format, VK_SAMPLE_COUNT_1_BIT, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                                    VK_IMAGE_USAGE_TRANSFER_SRC_BIT | (reuse ? VK_IMAGE_USAGE_TRANSFER_DST_BIT : 0),
                                    &resolve_view) : target;

   VkPipelineLayoutCreateInfo lci = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
   VkPipelineLayout layout; CHECK(vkCreatePipelineLayout(dev, &lci, NULL, &layout));
   VkPipelineShaderStageCreateInfo stages[2] = {
      {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
       .module = module(argv[2]), .pName = "main"},
      {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
       .module = module(argv[3]), .pName = "main"}};
   VkPipelineVertexInputStateCreateInfo vin = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
   VkPipelineInputAssemblyStateCreateInfo ia = {.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
      .topology = sample ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
   VkViewport viewport = {0, 0, W, H, 0, 1};
   VkRect2D scissor = {{0, 0}, {W, H}};
   VkPipelineViewportStateCreateInfo vp = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
      .viewportCount = 1, .pViewports = &viewport, .scissorCount = 1, .pScissors = &scissor};
   VkPipelineRasterizationStateCreateInfo rs = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
      .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE, .lineWidth = 1};
   VkPipelineMultisampleStateCreateInfo ms = {.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
      .rasterizationSamples = samples, .sampleShadingEnable = sample, .minSampleShading = 1};
   VkPipelineColorBlendAttachmentState blend[2] = {{.colorWriteMask = 0xf}, {.colorWriteMask = 0xf}};
   VkPipelineColorBlendStateCreateInfo cb = {.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
      .attachmentCount = reuse ? 2 : 1, .pAttachments = blend};
   VkDynamicState dynamic = VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY;
   VkPipelineDynamicStateCreateInfo dyn = {.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
      .dynamicStateCount = sample, .pDynamicStates = &dynamic};
   VkFormat formats[] = {format, VK_FORMAT_UNDEFINED};
   VkPipelineRenderingCreateInfo rendering = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
      .colorAttachmentCount = cb.attachmentCount, .pColorAttachmentFormats = formats};
   VkGraphicsPipelineCreateInfo pci = {.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
      .pNext = &rendering, .stageCount = 2, .pStages = stages, .pVertexInputState = &vin,
      .pInputAssemblyState = &ia, .pViewportState = &vp, .pRasterizationState = &rs,
      .pMultisampleState = &ms, .pColorBlendState = &cb, .pDynamicState = &dyn, .layout = layout,
      .basePipelineIndex = -1};
   VkPipeline pipeline; CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &pci, NULL, &pipeline));
   VkPipeline discard = VK_NULL_HANDLE;
   if (reuse) {
      formats[0] = VK_FORMAT_UNDEFINED;
      blend[0].colorWriteMask = blend[1].colorWriteMask = 0;
      CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &pci, NULL, &discard));
   }

   const VkDeviceSize bytes = W * H * 4;
   VkBufferCreateInfo bci = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes,
      .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
   VkBuffer buffer; CHECK(vkCreateBuffer(dev, &bci, NULL, &buffer));
   VkMemoryRequirements req; vkGetBufferMemoryRequirements(dev, buffer, &req);
   VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size,
      .memoryTypeIndex = memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                     VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
   VkDeviceMemory bmem; CHECK(vkAllocateMemory(dev, &ai, NULL, &bmem));
   CHECK(vkBindBufferMemory(dev, buffer, bmem, 0));

   VkCommandPoolCreateInfo cpi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
      .flags = reuse ? VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT : 0};
   VkCommandPool pool; CHECK(vkCreateCommandPool(dev, &cpi, NULL, &pool));
   VkCommandBufferAllocateInfo cai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
      .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
   VkCommandBuffer cmd; CHECK(vkAllocateCommandBuffers(dev, &cai, &cmd));
   uint32_t pixels[2][W * H];
   for (unsigned i = 0; i < (reuse ? 66u : 1u); ++i) {
      const bool clear_only = i >= 64;
      if (i && i % 16 == 0) {
         CHECK(vkResetCommandPool(dev, pool, VK_COMMAND_POOL_RESET_RELEASE_RESOURCES_BIT));
      } else if (i) {
         CHECK(vkResetCommandBuffer(cmd, i % 8 == 0 ? VK_COMMAND_BUFFER_RESET_RELEASE_RESOURCES_BIT : 0));
      }
      VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
      CHECK(vkBeginCommandBuffer(cmd, &begin));
      const VkPipelineStageFlags out = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
      barrier(cmd, target, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, 0,
              VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, out);
      if (sample && !reuse)
         barrier(cmd, resolve, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, 0,
                 VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, out);
      VkRenderingAttachmentInfo color = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
         .imageView = target_view, .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
         .resolveMode = sample && !reuse ? VK_RESOLVE_MODE_AVERAGE_BIT : VK_RESOLVE_MODE_NONE,
         .resolveImageView = reuse ? VK_NULL_HANDLE : resolve_view, .resolveImageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
         .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE};
      /* Vary the source so that a stale resolve cannot pass by repeating frame zero. */
      const unsigned green = clear_only ? i % 2 : (i / 2) % 2;
      color.clearValue.color.float32[1] = (float)green;
      VkRenderingAttachmentInfo colors[] = {color, {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO}};
      VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = scissor, .layerCount = 1,
         .colorAttachmentCount = cb.attachmentCount, .pColorAttachments = colors};
      vkCmdBeginRendering(cmd, &ri);
      if (!clear_only) {
         if (sample) vkCmdSetPrimitiveTopology(cmd, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST);
         if (reuse && (i & 1)) {
            /* The first pipeline ignores both slots. The next one needs the original target. */
            vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, discard);
            vkCmdDraw(cmd, 3, 1, 0, 0);
         }
         vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
         vkCmdDraw(cmd, 3, 1, 0, 0);
      }
      vkCmdEndRendering(cmd);
      barrier(cmd, reuse ? target : resolve,
              VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
              VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, out,
              VK_PIPELINE_STAGE_TRANSFER_BIT);
      if (reuse) {
         barrier(cmd, resolve, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0,
                 VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
         VkImageResolve region = {.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .extent = {W, H, 1}};
         vkCmdResolveImage(cmd, target, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           resolve, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &region);
         barrier(cmd, resolve, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                 VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT,
                 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
      }
      VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .imageExtent = {W, H, 1}};
      vkCmdCopyImageToBuffer(cmd, resolve, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, buffer, 1, &copy);
      VkMemoryBarrier readback = {.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
         .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
      vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                           0, 1, &readback, 0, NULL, 0, NULL);
      CHECK(vkEndCommandBuffer(cmd));
      VkSubmitInfo si = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd};
      CHECK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
      CHECK(vkQueueWaitIdle(queue));
      void *mapped;
      CHECK(vkMapMemory(dev, bmem, 0, bytes, 0, &mapped));
      if (reuse && ((uint32_t *)mapped)[0] != green * 0xff00u) {
         fprintf(stderr, "iteration %u lost the clear outside the triangle\n", i);
         return 1;
      }
      if (clear_only) {
         for (unsigned j = 0; j < W * H; j++) {
            if (((uint32_t *)mapped)[j] != green * 0xff00u) {
               fprintf(stderr, "iteration %u lost clear-only pixel %u\n", i, j);
               return 1;
            }
         }
      } else if (i == 0 || i == 2)
         memcpy(pixels[green], mapped, bytes);
      else if (memcmp(mapped, pixels[green], bytes)) {
         fprintf(stderr, "iteration %u changed pixels\n", i);
         return 1;
      }
      memset(mapped, 0, bytes);
      vkUnmapMemory(dev, bmem);
   }
   vkDestroyCommandPool(dev, pool, NULL);
   unsigned covered = 0;
   for (unsigned i = 0; i < W * H; i++) {
      printf("%08x%c", pixels[0][i], (i + 1) % W ? ' ' : '\n');
      covered += pixels[0][i] != 0;
   }
   fprintf(stderr, "covered %u of %u\n", covered, W * H);
   return covered ? 0 : 1;
}
