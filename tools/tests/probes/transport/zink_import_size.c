/* Import Vulkan memory of exactly the GL size as persistent buffers, as
 * Wine's opengl32 does for 32-bit programs, then write and read them.
 * cc zink_import_size.c -lEGL -lGLESv2 -lvulkan */
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl32.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

#define GL_HANDLE_TYPE_OPAQUE_FD_EXT 0x9586

static void need(int ok, const char *what)
{
   if (!ok) {
      fprintf(stderr, "%s failed (egl %x, gl %x)\n", what, eglGetError(), glGetError());
      exit(2);
   }
}

static VkDevice device(VkPhysicalDevice *gpu)
{
   VkInstance instance;
   VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_1};
   VkInstanceCreateInfo ici = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
   need(!vkCreateInstance(&ici, NULL, &instance), "vkCreateInstance");
   uint32_t count = 1;
   need(vkEnumeratePhysicalDevices(instance, &count, gpu) >= 0 && count, "Vulkan device");
   float priority = 1;
   VkDeviceQueueCreateInfo queue = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueCount = 1,
                                    .pQueuePriorities = &priority};
   const char *extension = "VK_KHR_external_memory_fd";
   VkDeviceCreateInfo dci = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &queue, .enabledExtensionCount = 1,
                             .ppEnabledExtensionNames = &extension};
   VkDevice dev;
   need(!vkCreateDevice(*gpu, &dci, NULL, &dev), "vkCreateDevice");
   return dev;
}

int main(void)
{
   EGLDisplay dpy = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
   need(eglInitialize(dpy, NULL, NULL), "eglInitialize");
   eglBindAPI(EGL_OPENGL_ES_API);
   EGLint attribs[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 2, EGL_NONE};
   EGLContext ctx = eglCreateContext(dpy, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, attribs);
   need(ctx && eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx), "GLES 3.2 context");
   printf("%s\n", glGetString(GL_RENDERER));

   void (*create_objects)(GLsizei, GLuint *) = (void *)eglGetProcAddress("glCreateMemoryObjectsEXT");
   void (*import_fd)(GLuint, GLuint64, GLenum, GLint) = (void *)eglGetProcAddress("glImportMemoryFdEXT");
   void (*storage)(GLenum, GLsizeiptr, GLuint, GLuint64) = (void *)eglGetProcAddress("glBufferStorageMemEXT");
   need(create_objects && import_fd && storage, "GL_EXT_memory_object_fd");

   VkPhysicalDevice gpu;
   VkDevice dev = device(&gpu);
   PFN_vkGetMemoryFdKHR get_fd = (void *)vkGetDeviceProcAddr(dev, "vkGetMemoryFdKHR");
   VkPhysicalDeviceMemoryProperties types;
   vkGetPhysicalDeviceMemoryProperties(gpu, &types);
   const VkMemoryPropertyFlags want = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                      VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   uint32_t type = 0;
   while (type < types.memoryTypeCount && (types.memoryTypes[type].propertyFlags & want) != want)
      type++;
   need(type < types.memoryTypeCount, "host-visible memory");

   static const uint32_t sizes[] = {1536, 16384, 100000, 64 << 20};
   int failures = 0;
   for (unsigned i = 0; i < 4; i++) {
      const uint32_t size = sizes[i];
      VkExportMemoryAllocateInfo export = {VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO,
                                           .handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
      VkMemoryAllocateInfo mai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &export, size, type};
      VkDeviceMemory memory;
      need(!vkAllocateMemory(dev, &mai, NULL, &memory), "vkAllocateMemory");
      VkMemoryGetFdInfoKHR info = {VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, .memory = memory,
                                   .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
      int fd = -1;
      need(!get_fd(dev, &info, &fd), "vkGetMemoryFdKHR");
      uint32_t *map;
      need(!vkMapMemory(dev, memory, 0, VK_WHOLE_SIZE, 0, (void **)&map), "vkMapMemory");
      map[0] = 0x11111111;
      map[size / 4 - 1] = 0x22222222;

      GLuint object, buffers[2];
      create_objects(1, &object);
      import_fd(object, size, GL_HANDLE_TYPE_OPAQUE_FD_EXT, fd);
      glGenBuffers(2, buffers);
      glBindBuffer(GL_COPY_READ_BUFFER, buffers[0]);
      storage(GL_COPY_READ_BUFFER, size, object, 0);
      GLenum error = glGetError();
      uint32_t got[2] = {0};
      if (!error) {
         glBindBuffer(GL_COPY_WRITE_BUFFER, buffers[1]);
         glBufferData(GL_COPY_WRITE_BUFFER, 8, NULL, GL_STREAM_READ);
         glCopyBufferSubData(GL_COPY_READ_BUFFER, GL_COPY_WRITE_BUFFER, 0, 0, 4);
         glCopyBufferSubData(GL_COPY_READ_BUFFER, GL_COPY_WRITE_BUFFER, size - 4, 4, 4);
         void *read = glMapBufferRange(GL_COPY_WRITE_BUFFER, 0, 8, GL_MAP_READ_BIT);
         need(read != NULL, "glMapBufferRange");
         got[0] = ((uint32_t *)read)[0];
         got[1] = ((uint32_t *)read)[1];
         glUnmapBuffer(GL_COPY_WRITE_BUFFER);
      }
      const int ok = !error && got[0] == 0x11111111 && got[1] == 0x22222222;
      printf("%9u bytes: gl error %x, first %08x, last %08x %s\n", size, error, got[0], got[1],
             ok ? "ok" : "FAIL");
      failures += !ok;
      glDeleteBuffers(2, buffers);
   }
   return failures != 0;
}
