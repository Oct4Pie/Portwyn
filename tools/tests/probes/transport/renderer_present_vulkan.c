/* Draws a present image through a Vulkan driver as virgl_render_server does:
 * the driver is opened directly and the image lives in imported shared memory.
 * Run by scripts/check/check-renderer-sandbox. argv: driver library */
#include "renderer_present.h"
#include "renderer_present_spirv.h"
#include <dlfcn.h>
#include <vulkan/vulkan.h>

static PFN_vkGetInstanceProcAddr get;
static VkInstance instance;
static VkDevice device;

#define VK(name) ((PFN_##name)get(instance, #name))
#define CHECK(call) \
   do { \
      const VkResult result_ = (call); \
      NEED(result_ == VK_SUCCESS, "%s returned %d", #call, result_); \
   } while (0)

static VkShaderModule
module(const uint32_t *code, size_t size)
{
   VkShaderModule result;
   CHECK(VK(vkCreateShaderModule)(device, &(VkShaderModuleCreateInfo){
      .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .codeSize = size, .pCode = code }, NULL, &result));
   return result;
}

int
main(int argc, char **argv)
{
   NEED(argc == 2, "usage: %s driver", argv[0]);
   void *library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
   NEED(library, "%s", dlerror());
   get = (PFN_vkGetInstanceProcAddr)dlsym(library, "vk_icdGetInstanceProcAddr");
   if (!get)
      get = (PFN_vkGetInstanceProcAddr)dlsym(library, "vkGetInstanceProcAddr");
   NEED(get, "no vkGetInstanceProcAddr");

   CHECK(((PFN_vkCreateInstance)get(NULL, "vkCreateInstance"))(&(VkInstanceCreateInfo){
      .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
      .pApplicationInfo = &(VkApplicationInfo){
         .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_1 } },
      NULL, &instance));
   uint32_t count = 1;
   VkPhysicalDevice gpu;
   NEED(VK(vkEnumeratePhysicalDevices)(instance, &count, &gpu) >= 0 && count, "no GPU");
   VkPhysicalDeviceDriverProperties driver = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES };
   VkPhysicalDeviceProperties2 properties = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver };
   VK(vkGetPhysicalDeviceProperties2)(gpu, &properties);
   printf("PROBE driver=%s\n", driver.driverName);

   const float priority = 1;
   const char *extensions[] = { VK_EXT_EXTERNAL_MEMORY_HOST_EXTENSION_NAME };
   CHECK(VK(vkCreateDevice)(gpu, &(VkDeviceCreateInfo){
      .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
      .queueCreateInfoCount = 1,
      .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){
         .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
         .queueCount = 1, .pQueuePriorities = &priority },
      .enabledExtensionCount = 1, .ppEnabledExtensionNames = extensions }, NULL, &device));
   VkQueue queue;
   VK(vkGetDeviceQueue)(device, 0, 0, &queue);

   const VkExternalMemoryHandleTypeFlagBits host = VK_EXTERNAL_MEMORY_HANDLE_TYPE_HOST_ALLOCATION_BIT_EXT;
   VkImage image;
   CHECK(VK(vkCreateImage)(device, &(VkImageCreateInfo){
      .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
      .pNext = &(VkExternalMemoryImageCreateInfo){
         .sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO, .handleTypes = host },
      .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_B8G8R8A8_UNORM,
      .extent = { WIDTH, HEIGHT, 1 }, .mipLevels = 1, .arrayLayers = 1,
      .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_LINEAR,
      .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT }, NULL, &image));
   VkMemoryRequirements needs;
   VK(vkGetImageMemoryRequirements)(device, image, &needs);
   VkSubresourceLayout layout;
   VK(vkGetImageSubresourceLayout)(device, image,
      &(VkImageSubresource){ .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT }, &layout);

   /* Named as vkr_shm_alloc() names it. */
   char name[32];
   snprintf(name, sizeof(name), "/vkr-host-mem-%d-%x-0", (int)getpid(), arc4random());
   const size_t size = (needs.size + 65535) & ~(size_t)65535;
   int fd = shm_open(name, O_CREAT | O_EXCL | O_RDWR, 0600);
   NEED(fd >= 0, "shared memory: errno %d", errno);
   shm_unlink(name);
   NEED(!ftruncate(fd, size), "shared memory size");
   void *map = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
   NEED(map != MAP_FAILED, "shared memory mapping");
   VkMemoryHostPointerPropertiesEXT pointer = {
      .sType = VK_STRUCTURE_TYPE_MEMORY_HOST_POINTER_PROPERTIES_EXT };
   CHECK(((PFN_vkGetMemoryHostPointerPropertiesEXT)VK(vkGetDeviceProcAddr)(
      device, "vkGetMemoryHostPointerPropertiesEXT"))(device, host, map, &pointer));
   const uint32_t types = pointer.memoryTypeBits & needs.memoryTypeBits;
   NEED(types, "no memory type for the shared image");
   VkDeviceMemory memory;
   CHECK(VK(vkAllocateMemory)(device, &(VkMemoryAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
      .pNext = &(VkImportMemoryHostPointerInfoEXT){
         .sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_HOST_POINTER_INFO_EXT,
         .handleType = host, .pHostPointer = map },
      .allocationSize = size, .memoryTypeIndex = (uint32_t)__builtin_ctz(types) }, NULL, &memory));
   CHECK(VK(vkBindImageMemory)(device, image, memory, 0));

   VkImageView view;
   CHECK(VK(vkCreateImageView)(device, &(VkImageViewCreateInfo){
      .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
      .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = VK_FORMAT_B8G8R8A8_UNORM,
      .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 } }, NULL, &view));
   VkRenderPass pass;
   CHECK(VK(vkCreateRenderPass)(device, &(VkRenderPassCreateInfo){
      .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1,
      .pAttachments = &(VkAttachmentDescription){
         .format = VK_FORMAT_B8G8R8A8_UNORM, .samples = VK_SAMPLE_COUNT_1_BIT,
         .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
         .finalLayout = VK_IMAGE_LAYOUT_GENERAL },
      .subpassCount = 1,
      .pSubpasses = &(VkSubpassDescription){
         .colorAttachmentCount = 1,
         .pColorAttachments = &(VkAttachmentReference){
            0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL } } }, NULL, &pass));
   VkFramebuffer framebuffer;
   CHECK(VK(vkCreateFramebuffer)(device, &(VkFramebufferCreateInfo){
      .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = pass,
      .attachmentCount = 1, .pAttachments = &view, .width = WIDTH, .height = HEIGHT, .layers = 1 },
      NULL, &framebuffer));

   uint32_t colors[2] = { arc4random(), arc4random() };
   const VkSpecializationMapEntry entries[] = { { 0, 0, 4 }, { 1, 4, 4 } };
   const VkSpecializationInfo constants = { 2, entries, sizeof(colors), colors };
   VkPipelineLayout pipeline_layout;
   CHECK(VK(vkCreatePipelineLayout)(device, &(VkPipelineLayoutCreateInfo){
      .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO }, NULL, &pipeline_layout));
   const VkPipelineShaderStageCreateInfo stages[] = {
      { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .pName = "main",
        .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = module(vert_spirv, sizeof(vert_spirv)) },
      { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .pName = "main",
        .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = module(frag_spirv, sizeof(frag_spirv)),
        .pSpecializationInfo = &constants } };
   VkPipeline pipeline;
   CHECK(VK(vkCreateGraphicsPipelines)(device, VK_NULL_HANDLE, 1, &(VkGraphicsPipelineCreateInfo){
      .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .stageCount = 2, .pStages = stages,
      .pVertexInputState = &(VkPipelineVertexInputStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO },
      .pInputAssemblyState = &(VkPipelineInputAssemblyStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
         .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST },
      .pViewportState = &(VkPipelineViewportStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
         .viewportCount = 1, .pViewports = &(VkViewport){ 0, 0, WIDTH, HEIGHT, 0, 1 },
         .scissorCount = 1, .pScissors = &(VkRect2D){ { 0, 0 }, { WIDTH, HEIGHT } } },
      .pRasterizationState = &(VkPipelineRasterizationStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1 },
      .pMultisampleState = &(VkPipelineMultisampleStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
         .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT },
      .pColorBlendState = &(VkPipelineColorBlendStateCreateInfo){
         .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
         .pAttachments = &(VkPipelineColorBlendAttachmentState){ .colorWriteMask = 15 } },
      .layout = pipeline_layout, .renderPass = pass }, NULL, &pipeline));

   VkCommandPool pool;
   CHECK(VK(vkCreateCommandPool)(device, &(VkCommandPoolCreateInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO }, NULL, &pool));
   VkCommandBuffer commands;
   CHECK(VK(vkAllocateCommandBuffers)(device, &(VkCommandBufferAllocateInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
      .commandBufferCount = 1 }, &commands));
   CHECK(VK(vkBeginCommandBuffer)(commands, &(VkCommandBufferBeginInfo){
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO }));
   VK(vkCmdBeginRenderPass)(commands, &(VkRenderPassBeginInfo){
      .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .renderPass = pass,
      .framebuffer = framebuffer, .renderArea = { { 0, 0 }, { WIDTH, HEIGHT } },
      .clearValueCount = 1, .pClearValues = &(VkClearValue){ 0 } }, VK_SUBPASS_CONTENTS_INLINE);
   VK(vkCmdBindPipeline)(commands, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
   VK(vkCmdDraw)(commands, 3, 1, 0, 0);
   VK(vkCmdEndRenderPass)(commands);
   VK(vkCmdPipelineBarrier)(commands, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
      VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &(VkMemoryBarrier){
         .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
         .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
         .dstAccessMask = VK_ACCESS_HOST_READ_BIT }, 0, NULL, 0, NULL);
   CHECK(VK(vkEndCommandBuffer)(commands));
   CHECK(VK(vkQueueSubmit)(queue, 1, &(VkSubmitInfo){
      .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
      .commandBufferCount = 1, .pCommandBuffers = &commands }, VK_NULL_HANDLE));
   CHECK(VK(vkQueueWaitIdle)(queue));

   /* The shader's red is byte 2 of a BGRA pixel. */
   for (int i = 0; i < 2; i++)
      colors[i] = (colors[i] & 0xff00ff00u) | (colors[i] >> 16 & 0xff) | (colors[i] & 0xff) << 16;
   check_shared_image(fd, layout.offset, layout.rowPitch, colors[0], colors[1]);
   /* A driver saves its shader caches when it closes. */
   VK(vkDestroyPipeline)(device, pipeline, NULL);
   VK(vkDestroyDevice)(device, NULL);
   VK(vkDestroyInstance)(instance, NULL);
   return 0;
}
