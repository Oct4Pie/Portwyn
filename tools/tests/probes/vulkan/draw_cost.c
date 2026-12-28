/* SPDX-License-Identifier: MIT
 * Portable offscreen draw-cost ladder.
 * Record time, calling-thread CPU time and drained throughput are distinct.
 * Readback is outside timing. The range, upload, state, cull and blend
 * diagnostics check four tiles. Facing checks every pixel in eight tiles.
 */
#define main unused_geometry_main
#include "kosmickrisp_geometry_shader.c"
#undef main
#include <time.h>
#include <errno.h>
#ifdef DRAW_INSTRUCTIONS
#include <libproc.h>
#include <unistd.h>
static uint64_t instructions(void) {
    struct rusage_info_v6 info;
    if(proc_pid_rusage(getpid(),RUSAGE_INFO_V6,(rusage_info_t *)&info)) abort();
    return info.ri_instructions;
}
#endif
#define CHECK(x) do { VkResult r=(x); if(r!=VK_SUCCESS) { fprintf(stderr,"%s: %d\n",#x,r); exit(1); } } while(0)
static uint64_t ns(clockid_t clock) {
    struct timespec t; if(clock_gettime(clock,&t)) abort();
    return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;
}
static unsigned number(const char *s, unsigned max) {
    char *end; errno=0; unsigned long n=strtoul(s,&end,10);
    if(errno || *end || !*s || n<1 || n>max) exit(2);
    return (unsigned)n;
}
static void make_buffer(VkPhysicalDevice p,VkDevice d,VkDeviceSize size,
                        VkBufferUsageFlags usage,VkBuffer *b,VkDeviceMemory *m,void **map) {
    VkBufferCreateInfo ci={.sType=VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,.size=size,.usage=usage};
    CHECK(vkCreateBuffer(d,&ci,NULL,b)); VkMemoryRequirements req; vkGetBufferMemoryRequirements(d,*b,&req);
    uint32_t type=memory_type(p,req.memoryTypeBits,VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT|VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if(type==UINT32_MAX) exit(77);
    VkMemoryAllocateInfo ai={.sType=VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,.allocationSize=req.size,.memoryTypeIndex=type};
    CHECK(vkAllocateMemory(d,&ai,NULL,m)); CHECK(vkBindBufferMemory(d,*b,*m,0)); CHECK(vkMapMemory(d,*m,0,VK_WHOLE_SIZE,0,map));
}
int main(int argc,char **argv) {
    if(argc!=8) { fprintf(stderr,"usage: %s vert.spv frag.spv same|push|descriptor|vertex|pipeline|dynamic|indexed|ranges|uploads|state|cull|blend|rebind|facing draws frames command_buffers pipeline_period\n",argv[0]); return 2; }
    const char *variant=argv[3];
    const char *names[]={"same","push","descriptor","vertex","pipeline","dynamic","indexed","ranges","uploads","state","cull","blend","rebind","facing"};
    const unsigned count_names=sizeof(names)/sizeof(names[0]);
    unsigned v=0; while(v<count_names && strcmp(variant,names[v])) v++; if(v==count_names) return 2;
    bool ranges=v==7,uploads=v==8,cull=v==10,state=v==9 || cull;
    bool blend=v==11,tiles=ranges || uploads || state || blend;
    bool facing=v==13;
    unsigned draws=number(argv[4],100000),frames=number(argv[5],10000),cbs=number(argv[6],256),period=number(argv[7],100000);
    if(cbs>draws) return 2;
    if(blend && (cbs!=1 || draws!=4)) {
        fprintf(stderr,"blend requires 4 draws in 1 command buffer\n");
        return 2;
    }
    if(ranges && (cbs!=1 || draws!=6)) {
        fprintf(stderr,"ranges requires 6 draws in 1 command buffer\n");
        return 2;
    }
    if((uploads || facing) && (cbs!=1 || draws!=8)) {
        fprintf(stderr,"%s requires 8 draws in 1 command buffer\n",variant);
        return 2;
    }
    if(state && (cbs!=1 || draws!=10)) {
        fprintf(stderr,"%s requires 10 draws in 1 command buffer\n",variant);
        return 2;
    }
    VkApplicationInfo app={.sType=VK_STRUCTURE_TYPE_APPLICATION_INFO,.apiVersion=VK_API_VERSION_1_1,.pApplicationName="portwyn-draw-cost"};
    const char *portability=VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME;
    bool portable=has_instance_extension(portability);
    VkInstanceCreateInfo ici={.sType=VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,.pApplicationInfo=&app,
        .flags=portable?VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR:0,.enabledExtensionCount=portable?1:0,.ppEnabledExtensionNames=&portability};
    VkInstance instance; CHECK(vkCreateInstance(&ici,NULL,&instance));
    uint32_t count=0; CHECK(vkEnumeratePhysicalDevices(instance,&count,NULL)); if(count!=1) return 77;
    VkPhysicalDevice physical; CHECK(vkEnumeratePhysicalDevices(instance,&count,&physical));
    VkPhysicalDeviceProperties properties; vkGetPhysicalDeviceProperties(physical,&properties);
    uint32_t high=properties.limits.maxVertexInputBindings-1;
    if(high>31) high=31;
    fprintf(stderr,"DRAW_COST_DEVICE vendor=%u device=%u api=%u name=%s\n",properties.vendorID,properties.deviceID,properties.apiVersion,properties.deviceName);
    uint32_t nf=0; vkGetPhysicalDeviceQueueFamilyProperties(physical,&nf,NULL);
    VkQueueFamilyProperties *families=calloc(nf,sizeof(*families)); vkGetPhysicalDeviceQueueFamilyProperties(physical,&nf,families);
    unsigned family=0; while(family<nf && !(families[family].queueFlags&VK_QUEUE_GRAPHICS_BIT)) family++; free(families); if(family==nf) return 77;
    uint32_t ne=0; CHECK(vkEnumerateDeviceExtensionProperties(physical,NULL,&ne,NULL));
    VkExtensionProperties *exts=calloc(ne,sizeof(*exts)); CHECK(vkEnumerateDeviceExtensionProperties(physical,NULL,&ne,exts));
    const char *subset="VK_KHR_portability_subset"; bool has_subset=false;
    for(unsigned i=0;i<ne;i++) if(!strcmp(exts[i].extensionName,subset)) has_subset=true; free(exts);
    float priority=1; VkDeviceQueueCreateInfo qi={.sType=VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,.queueFamilyIndex=family,.queueCount=1,.pQueuePriorities=&priority};
    VkDeviceCreateInfo di={.sType=VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,.queueCreateInfoCount=1,.pQueueCreateInfos=&qi,.enabledExtensionCount=has_subset?1:0,.ppEnabledExtensionNames=&subset};
    VkDevice d; CHECK(vkCreateDevice(physical,&di,NULL,&d)); VkQueue queue; vkGetDeviceQueue(d,family,0,&queue);
    VkBuffer buffers[5]; VkDeviceMemory mem[5]; void *maps[5];
    for(unsigned i=0;i<5;i++) make_buffer(physical,d,i==4?IMAGE_BYTES:256,
        VK_BUFFER_USAGE_VERTEX_BUFFER_BIT|VK_BUFFER_USAGE_INDEX_BUFFER_BIT|VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT|VK_BUFFER_USAGE_TRANSFER_DST_BIT,&buffers[i],&mem[i],&maps[i]);
    const float vertices[]={-0.125f,-0.125f,0.125f,-0.125f,0,0.125f};
    memcpy(maps[0],vertices,sizeof(vertices)); memcpy((char*)maps[0]+64,vertices,sizeof(vertices));
    if(tiles || facing) {
        unsigned columns=facing?8:4;
        for(unsigned tile=0;tile<columns;tile++) {
            float *dst=(float*)((char*)maps[0]+(256/columns)*tile);
            memcpy(dst,vertices,sizeof(vertices));
            for(unsigned k=0;k<3;k++) dst[k*2]+=(2.0f*tile+1)/columns-1;
        }
        if(ranges) fprintf(stderr,"DRAW_RANGES bindings=0,%u\n",high);
    }
    const uint32_t indices[]={0,1,2}; memcpy(maps[1],indices,sizeof(indices));
    const float color[]={0.25f,0.5f,0.75f,1}; memcpy(maps[2],color,sizeof(color)); memcpy(maps[3],color,sizeof(color));
    if(uploads || state) {
        const float alternate[]={0.75f,0.5f,0.25f,1};
        memcpy(maps[3],alternate,sizeof(alternate));
    }
    VkImageCreateInfo imci={.sType=VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,.imageType=VK_IMAGE_TYPE_2D,.format=VK_FORMAT_R8G8B8A8_UNORM,
        .extent={WIDTH,HEIGHT,1},.mipLevels=1,.arrayLayers=1,.samples=VK_SAMPLE_COUNT_1_BIT,.tiling=VK_IMAGE_TILING_OPTIMAL,.usage=VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT|VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
    VkImage image; CHECK(vkCreateImage(d,&imci,NULL,&image)); VkMemoryRequirements req; vkGetImageMemoryRequirements(d,image,&req);
    VkMemoryAllocateInfo ai={.sType=VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,.allocationSize=req.size,.memoryTypeIndex=memory_type(physical,req.memoryTypeBits,VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
    VkDeviceMemory image_mem; CHECK(vkAllocateMemory(d,&ai,NULL,&image_mem)); CHECK(vkBindImageMemory(d,image,image_mem,0));
    VkImageViewCreateInfo ivci={.sType=VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,.image=image,.viewType=VK_IMAGE_VIEW_TYPE_2D,.format=imci.format,.subresourceRange={VK_IMAGE_ASPECT_COLOR_BIT,0,1,0,1}};
    VkImageView view; CHECK(vkCreateImageView(d,&ivci,NULL,&view));
    VkAttachmentDescription attachment={.format=imci.format,.samples=VK_SAMPLE_COUNT_1_BIT,.loadOp=VK_ATTACHMENT_LOAD_OP_CLEAR,.storeOp=VK_ATTACHMENT_STORE_OP_STORE,.initialLayout=VK_IMAGE_LAYOUT_UNDEFINED,.finalLayout=VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL};
    VkAttachmentReference ref={0,VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL}; VkSubpassDescription sub={.pipelineBindPoint=VK_PIPELINE_BIND_POINT_GRAPHICS,.colorAttachmentCount=1,.pColorAttachments=&ref};
    VkSubpassDependency deps[2]={
        {.srcSubpass=VK_SUBPASS_EXTERNAL,.dstSubpass=0,.srcStageMask=VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,.dstStageMask=VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,.srcAccessMask=VK_ACCESS_MEMORY_WRITE_BIT,.dstAccessMask=VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT},
        {.srcSubpass=0,.dstSubpass=VK_SUBPASS_EXTERNAL,.srcStageMask=VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,.dstStageMask=VK_PIPELINE_STAGE_TRANSFER_BIT,.srcAccessMask=VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,.dstAccessMask=VK_ACCESS_TRANSFER_READ_BIT}};
    VkRenderPassCreateInfo rpci={.sType=VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,.attachmentCount=1,.pAttachments=&attachment,.subpassCount=1,.pSubpasses=&sub,.dependencyCount=2,.pDependencies=deps};
    VkRenderPass pass; CHECK(vkCreateRenderPass(d,&rpci,NULL,&pass));
    VkFramebufferCreateInfo fbci={.sType=VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,.renderPass=pass,.attachmentCount=1,.pAttachments=&view,.width=WIDTH,.height=HEIGHT,.layers=1};
    VkFramebuffer fb; CHECK(vkCreateFramebuffer(d,&fbci,NULL,&fb));
    VkDescriptorSetLayoutBinding binding={.binding=0,.descriptorType=VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,.descriptorCount=1,.stageFlags=VK_SHADER_STAGE_VERTEX_BIT};
    VkDescriptorSetLayoutCreateInfo slci={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,.bindingCount=1,.pBindings=&binding};
    VkDescriptorSetLayout sl; CHECK(vkCreateDescriptorSetLayout(d,&slci,NULL,&sl));
    VkPushConstantRange push={.stageFlags=VK_SHADER_STAGE_VERTEX_BIT,.size=4};
    VkPipelineLayoutCreateInfo plci={.sType=VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,.setLayoutCount=1,.pSetLayouts=&sl,.pushConstantRangeCount=1,.pPushConstantRanges=&push};
    VkPipelineLayout layout; CHECK(vkCreatePipelineLayout(d,&plci,NULL,&layout));
    VkDescriptorPoolSize pool_size={VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,2};
    VkDescriptorPoolCreateInfo dpci={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,.maxSets=2,.poolSizeCount=1,.pPoolSizes=&pool_size};
    VkDescriptorPool dp; CHECK(vkCreateDescriptorPool(d,&dpci,NULL,&dp)); VkDescriptorSet sets[2]; VkDescriptorSetLayout layouts[]={sl,sl};
    VkDescriptorSetAllocateInfo sai={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,.descriptorPool=dp,.descriptorSetCount=2,.pSetLayouts=layouts}; CHECK(vkAllocateDescriptorSets(d,&sai,sets));
    for(unsigned i=0;i<2;i++) { VkDescriptorBufferInfo info={buffers[2+i],0,16}; VkWriteDescriptorSet write={.sType=VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,.dstSet=sets[i],.descriptorCount=1,.descriptorType=VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,.pBufferInfo=&info}; vkUpdateDescriptorSets(d,1,&write,0,NULL); }
    VkShaderModule shaders[]={load_shader(d,argv[1]),load_shader(d,argv[2])}; if(!shaders[0]||!shaders[1]) return 1;
    VkPipelineShaderStageCreateInfo stages[]={
        {.sType=VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,.stage=VK_SHADER_STAGE_VERTEX_BIT,.module=shaders[0],.pName="main"},
        {.sType=VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,.stage=VK_SHADER_STAGE_FRAGMENT_BIT,.module=shaders[1],.pName="main"}};
    VkVertexInputBindingDescription vb={0,8,VK_VERTEX_INPUT_RATE_VERTEX}; VkVertexInputAttributeDescription va={0,0,VK_FORMAT_R32G32_SFLOAT,0};
    VkPipelineVertexInputStateCreateInfo vi={.sType=VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,.vertexBindingDescriptionCount=1,.pVertexBindingDescriptions=&vb,.vertexAttributeDescriptionCount=1,.pVertexAttributeDescriptions=&va};
    VkPipelineInputAssemblyStateCreateInfo ia={.sType=VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,.topology=VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkViewport viewport={0,0,WIDTH,HEIGHT,0,1}; VkRect2D rect={{0,0},{WIDTH,HEIGHT}};
    VkPipelineViewportStateCreateInfo vp={.sType=VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,.viewportCount=1,.pViewports=&viewport,.scissorCount=1,.pScissors=&rect};
    VkPipelineRasterizationStateCreateInfo rs={.sType=VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,.polygonMode=VK_POLYGON_MODE_FILL,.lineWidth=1};
    VkPipelineMultisampleStateCreateInfo ms={.sType=VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,.rasterizationSamples=VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState ba={.colorWriteMask=15}; VkPipelineColorBlendStateCreateInfo bs={.sType=VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,.attachmentCount=1,.pAttachments=&ba};
    VkDynamicState dynamic[]={VK_DYNAMIC_STATE_SCISSOR,VK_DYNAMIC_STATE_BLEND_CONSTANTS};
    VkPipelineDynamicStateCreateInfo ds={.sType=VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,.dynamicStateCount=blend?2u:1u,.pDynamicStates=dynamic};
    VkGraphicsPipelineCreateInfo pci={.sType=VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,.stageCount=2,.pStages=stages,.pVertexInputState=&vi,.pInputAssemblyState=&ia,.pViewportState=&vp,.pRasterizationState=&rs,.pMultisampleState=&ms,.pColorBlendState=&bs,.pDynamicState=&ds,.layout=layout,.renderPass=pass,.basePipelineIndex=-1};
    const unsigned pipeline_count=facing?5:2;
    VkPipeline pipelines[5]; for(unsigned i=0;i<pipeline_count;i++) {
        if(ranges && i) vb.binding=va.binding=high;
        if(cull && i) rs.cullMode=VK_CULL_MODE_FRONT_AND_BACK;
        if(facing) {
            rs.cullMode=i<2?VK_CULL_MODE_BACK_BIT:i<4?VK_CULL_MODE_FRONT_BIT:VK_CULL_MODE_FRONT_AND_BACK;
            rs.frontFace=(i==1 || i==2)?VK_FRONT_FACE_COUNTER_CLOCKWISE:VK_FRONT_FACE_CLOCKWISE;
        }
        ba.blendEnable=!facing && (i || blend);
        ba.srcColorBlendFactor=ba.srcAlphaBlendFactor=VK_BLEND_FACTOR_ONE;
        if(blend) ba.srcColorBlendFactor=VK_BLEND_FACTOR_CONSTANT_COLOR;
        ba.dstColorBlendFactor=ba.dstAlphaBlendFactor=VK_BLEND_FACTOR_ZERO;
        CHECK(vkCreateGraphicsPipelines(d,VK_NULL_HANDLE,1,&pci,NULL,&pipelines[i]));
    }
    VkCommandPoolCreateInfo cpci={.sType=VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,.flags=VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,.queueFamilyIndex=family};
    VkCommandPool pool; CHECK(vkCreateCommandPool(d,&cpci,NULL,&pool)); VkCommandBuffer *cmds=calloc(cbs,sizeof(*cmds));
    VkCommandBufferAllocateInfo cai={.sType=VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,.commandPool=pool,.level=VK_COMMAND_BUFFER_LEVEL_PRIMARY,.commandBufferCount=cbs}; CHECK(vkAllocateCommandBuffers(d,&cai,cmds));
    VkFenceCreateInfo fci={.sType=VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}; VkFence fence; CHECK(vkCreateFence(d,&fci,NULL,&fence));
    VkQueryPool queries=VK_NULL_HANDLE;
    if(state) {
        VkQueryPoolCreateInfo q={.sType=VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
            .queryType=VK_QUERY_TYPE_OCCLUSION,.queryCount=3};
        CHECK(vkCreateQueryPool(d,&q,NULL,&queries));
    }
    uint64_t record=0,cpu=0,total=0;
#ifdef DRAW_INSTRUCTIONS
    uint64_t instr=0;
#endif
    for(unsigned frame=0;frame<frames+3;frame++) {
        CHECK(vkResetCommandPool(d,pool,0));
#ifdef DRAW_INSTRUCTIONS
        uint64_t first_instruction=instructions();
#endif
        uint64_t start=ns(CLOCK_MONOTONIC),cpu_start=ns(CLOCK_THREAD_CPUTIME_ID);
        for(unsigned cb=0;cb<cbs;cb++) {
            VkCommandBuffer cmd=cmds[cb]; VkCommandBufferBeginInfo begin={.sType=VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,.flags=VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT}; CHECK(vkBeginCommandBuffer(cmd,&begin));
            VkClearValue clear={.color={{0,0,0,1}}}; VkRenderPassBeginInfo rb={.sType=VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,.renderPass=pass,.framebuffer=fb,.renderArea=rect,.clearValueCount=1,.pClearValues=&clear};
            if(state) vkCmdResetQueryPool(cmd,queries,0,3);
            vkCmdBeginRenderPass(cmd,&rb,VK_SUBPASS_CONTENTS_INLINE); vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[0]);
            vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,layout,0,1,sets,0,NULL);
            float scale=1; vkCmdPushConstants(cmd,layout,VK_SHADER_STAGE_VERTEX_BIT,0,4,&scale);
            VkDeviceSize offset=0; vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset); vkCmdBindIndexBuffer(cmd,buffers[1],0,VK_INDEX_TYPE_UINT32); vkCmdSetScissor(cmd,0,1,&rect);
            unsigned first=(unsigned)((uint64_t)draws*cb/cbs),end=(unsigned)((uint64_t)draws*(cb+1)/cbs);
            if(ranges) vkCmdBindVertexBuffers(cmd,high,1,buffers,&offset);
            for(unsigned i=first;i<end;i++) {
                if(facing) {
                    /* First change only winding, then only culling. Preserve
                     * the narrowed scissor across the exit from cull-all. */
                    static const unsigned order[]={0,1,2,3,4,0,0,2};
                    VkRect2D one={{6*WIDTH/8,0},{WIDTH/8,HEIGHT}};
                    if(i==5 || i==7) vkCmdSetScissor(cmd,0,1,i==5?&one:&rect);
                    if(i && order[i]!=order[i-1])
                        vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[order[i]]);
                    offset=i*32;
                    vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset);
                }
                if(blend) {
                    // Hold the green mask through a draw, then restore red.
                    // The last and first masks match across encoder resets.
                    const float mask[][4]={{1,0,0,1},{0,1,0,1}};
                    if(i!=2) vkCmdSetBlendConstants(cmd,mask[i==1]);
                    offset=i*64;
                    vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset);
                }
                /* Rebind an unused slot, then switch to a layout that needs it.
                 * Both address changes and earlier recorded draws must survive. */
                if(ranges) {
                    if(i==1) { offset=128; vkCmdBindVertexBuffers(cmd,high,1,buffers,&offset); }
                    if(i==2) { offset=64; vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset); }
                    if(i==3) vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[1]);
                    if(i==4) { offset=192; vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset); }
                    if(i==5) vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[0]);
                }
                if(v==1) { scale=(i&1)?1:0.99f; vkCmdPushConstants(cmd,layout,VK_SHADER_STAGE_VERTEX_BIT,0,4,&scale); }
                if(v==2) vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,layout,0,1,&sets[i&1],0,NULL);
                if(v==3) { offset=(i&1)*64; vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset); }
                if(v==4 && i%period==0) vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[(i/period)&1]);
                if(v==12 && i%period==0) vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[0]);
                if(v==5) { VkRect2D r=rect; r.extent.width-=i&1; vkCmdSetScissor(cmd,0,1,&r); }
                if(uploads && !(i&1)) {
                    /* Draw each tile twice in order 0,3,2,1. The sign of
                     * the push constant mirrors the two left positions. */
                    offset=(i/4)*64;
                    scale=(i==2 || i==4)?-1.0f:1.0f;
                    vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset);
                    vkCmdPushConstants(cmd,layout,VK_SHADER_STAGE_VERTEX_BIT,0,4,&scale);
                    vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,layout,0,1,&sets[(i/2)&1],0,NULL);
                }
                if(state) {
                    /* The culling pipeline must restore the same scissor
                     * on return even though the app never changed it. */
                    if(i==2 || i==7) {
                        if(cull) {
                            vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,pipelines[i==2]);
                        } else {
                            VkRect2D clip={{0,0},{1,1}};
                            vkCmdSetScissor(cmd,0,1,i==2?&clip:&rect);
                        }
                    }
                    if(i==3 || i==6 || i==9) {
                        offset+=64;
                        vkCmdBindVertexBuffers(cmd,0,1,buffers,&offset);
                    }
                    if(i==5) vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,layout,0,1,&sets[1],0,NULL);
                    if(i==1 || i==4 || i==8) vkCmdBeginQuery(cmd,queries,i/4,0);
                }
                if(v==6 || state) vkCmdDrawIndexed(cmd,3,1,0,0,0); else vkCmdDraw(cmd,3,1,0,0);
                if(state && (i==1 || i==4 || i==8)) vkCmdEndQuery(cmd,queries,i/4);
            }
            vkCmdEndRenderPass(cmd); CHECK(vkEndCommandBuffer(cmd));
        }
        uint64_t cpu_end=ns(CLOCK_THREAD_CPUTIME_ID),record_end=ns(CLOCK_MONOTONIC);
#ifdef DRAW_INSTRUCTIONS
        if(frame>=3) instr+=instructions()-first_instruction;
#endif
        CHECK(vkResetFences(d,1,&fence)); VkSubmitInfo submit={.sType=VK_STRUCTURE_TYPE_SUBMIT_INFO,.commandBufferCount=cbs,.pCommandBuffers=cmds}; CHECK(vkQueueSubmit(queue,1,&submit,fence)); CHECK(vkWaitForFences(d,1,&fence,VK_TRUE,UINT64_C(60000000000)));
        uint64_t end=ns(CLOCK_MONOTONIC); if(frame>=3) { record+=record_end-start; cpu+=cpu_end-cpu_start; total+=end-start; }
    }
    /* Separate readback; timing never includes the diagnostic copy. */
    CHECK(vkResetCommandPool(d,pool,0)); VkCommandBuffer cmd=cmds[0]; VkCommandBufferBeginInfo begin={.sType=VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}; CHECK(vkBeginCommandBuffer(cmd,&begin));
    VkBufferImageCopy copy={.imageSubresource={VK_IMAGE_ASPECT_COLOR_BIT,0,0,1},.imageExtent={WIDTH,HEIGHT,1}}; vkCmdCopyImageToBuffer(cmd,image,VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,buffers[4],1,&copy);
    VkMemoryBarrier barrier={.sType=VK_STRUCTURE_TYPE_MEMORY_BARRIER,.srcAccessMask=VK_ACCESS_TRANSFER_WRITE_BIT,.dstAccessMask=VK_ACCESS_HOST_READ_BIT}; vkCmdPipelineBarrier(cmd,VK_PIPELINE_STAGE_TRANSFER_BIT,VK_PIPELINE_STAGE_HOST_BIT,0,1,&barrier,0,NULL,0,NULL); CHECK(vkEndCommandBuffer(cmd));
    VkSubmitInfo submit={.sType=VK_STRUCTURE_TYPE_SUBMIT_INFO,.commandBufferCount=1,.pCommandBuffers=&cmd}; CHECK(vkQueueSubmit(queue,1,&submit,VK_NULL_HANDLE)); CHECK(vkQueueWaitIdle(queue));
    unsigned char *pixel=(unsigned char*)maps[4]+(WIDTH*(HEIGHT/2)+WIDTH/2)*4; unsigned char expected[]={64,128,191,255};
    bool good=true;
    if(facing) {
        /* At positive viewport height these triangles wind clockwise.
         * Integer vertices keep every sample center off the edges. */
        _Static_assert(WIDTH==64 && HEIGHT==64,"facing reference assumes eight 8-pixel tiles");
        const bool visible[]={true,false,true,false,false,false,true,true};
        unsigned mismatches=0;
        for(int y=0;y<HEIGHT;y++) for(int x=0;x<WIDTH;x++) {
            int row=y-28;
            bool inside=row>=0 && 2*abs(2*(x%8)-7)<15-2*row;
            const unsigned char *p=(unsigned char*)maps[4]+4*(y*WIDTH+x);
            for(int c=0;c<4;c++) {
                int want=(c==3 || (visible[x/8] && inside))?expected[c]:0;
                if(abs((int)p[c]-want)>1) { mismatches++; break; }
            }
        }
        fprintf(stderr,"DRAW_FACING wrong_pixels=%u/%u\n",mismatches,WIDTH*HEIGHT);
        good=mismatches==0;
        pixel=(unsigned char*)maps[4]+(WIDTH*(HEIGHT/2)+WIDTH/16)*4;
    }
    if(state) {
        uint64_t hits[3];
        CHECK(vkGetQueryPoolResults(d,queries,0,3,sizeof(hits),hits,sizeof(hits[0]),VK_QUERY_RESULT_64_BIT));
        fprintf(stderr,"DRAW_STATE visible=%d,%d,%d\n",hits[0]!=0,hits[1]!=0,hits[2]!=0);
        good=hits[0]!=0 && hits[1]==0 && hits[2]!=0;
        vkDestroyQueryPool(d,queries,NULL);
    }
    if(tiles) pixel=(unsigned char*)maps[4]+(WIDTH*(HEIGHT/2)+WIDTH/8)*4;
    for(unsigned tile=0;tile<(tiles?4u:1u);tile++) {
        unsigned char *p=pixel+tile*(WIDTH/4)*4;
        if(blend) {
            bool red=tile==0 || tile==3;
            expected[0]=red?64:0;
            expected[1]=red?0:128;
            expected[2]=0;
            fprintf(stderr,"DRAW_BLEND tile=%u pixel=%u,%u,%u,%u\n",tile,p[0],p[1],p[2],p[3]);
        }
        if(state) {
            const unsigned char colors[][4]={{64,128,191,255},{0,0,0,255},{191,128,64,255},{191,128,64,255}};
            memcpy(expected,colors[tile],sizeof(expected));
            fprintf(stderr,"DRAW_STATE tile=%u pixel=%u,%u,%u,%u\n",tile,p[0],p[1],p[2],p[3]);
        }
        if(uploads) {
            expected[0]=(tile&1)?191:64;
            expected[2]=(tile&1)?64:191;
            fprintf(stderr,"DRAW_UPLOADS tile=%u pixel=%u,%u,%u,%u\n",tile,p[0],p[1],p[2],p[3]);
        }
        for(unsigned i=0;i<4;i++) if(abs((int)p[i]-expected[i])>1) good=false;
        if(ranges) fprintf(stderr,"DRAW_RANGES tile=%u pixel=%u,%u,%u,%u\n",tile,p[0],p[1],p[2],p[3]);
    }
    double n=(double)draws*frames;
#ifdef DRAW_INSTRUCTIONS
    fprintf(stderr,"INSTRUCTIONS_PER_DRAW:%.3f\n",instr/n);
#endif
    printf("{\"variant\":\"%s\",\"draws\":%u,\"frames\":%u,\"command_buffers\":%u,\"pipeline_period\":%u,\"record_ns_per_draw\":%.3f,\"cpu_ns_per_draw\":%.3f,\"drained_ns_per_draw\":%.3f,\"draws_per_second\":%.3f,\"pixel\":[%u,%u,%u,%u],\"output_verified\":%s}\n",variant,draws,frames,cbs,period,record/n,cpu/n,total/n,1e9*n/total,pixel[0],pixel[1],pixel[2],pixel[3],good?"true":"false");
    vkDestroyFence(d,fence,NULL); vkDestroyCommandPool(d,pool,NULL); free(cmds);
    for(unsigned i=0;i<pipeline_count;i++) vkDestroyPipeline(d,pipelines[i],NULL);
    for(unsigned i=0;i<2;i++) vkDestroyShaderModule(d,shaders[i],NULL);
    vkDestroyPipelineLayout(d,layout,NULL); vkDestroyDescriptorPool(d,dp,NULL); vkDestroyDescriptorSetLayout(d,sl,NULL);
    vkDestroyFramebuffer(d,fb,NULL);vkDestroyRenderPass(d,pass,NULL);vkDestroyImageView(d,view,NULL);vkDestroyImage(d,image,NULL);vkFreeMemory(d,image_mem,NULL);
    for(unsigned i=0;i<5;i++) { vkUnmapMemory(d,mem[i]);vkDestroyBuffer(d,buffers[i],NULL);vkFreeMemory(d,mem[i],NULL); }
    vkDestroyDevice(d,NULL); vkDestroyInstance(instance,NULL); return good?0:1;
}
