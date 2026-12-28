/* Draw into and sample dma-bufs that another process can also write.
 * cc zink_shared_writer.c -lEGL -lGLESv2; needs /dev/udmabuf.
 * Set ZINK_DESKTOP_SOLE_WRITER to 0 or 1 and pass the same value. */
#define _GNU_SOURCE
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <fcntl.h>
#include <linux/udmabuf.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define W 256
#define H 256
#define RED 0xff0000ffu
#define GREEN 0xff00ff00u
#define BLUE 0xffff0000u
#define FOURCC_ABGR8888 0x34324241

static int failures;

static void check(const char *what, uint32_t got, uint32_t want)
{
   printf("%-44s %08x want %08x %s\n", what, got, want, got == want ? "ok" : "FAIL");
   failures += got != want;
}

static void need(int ok, const char *what)
{
   if (!ok) {
      fprintf(stderr, "%s failed (egl %x, gl %x)\n", what, eglGetError(), glGetError());
      exit(2);
   }
}

static int shared(uint32_t **map)
{
   const size_t size = W * H * 4;
   int mem = memfd_create("shared", MFD_ALLOW_SEALING);
   need(mem >= 0 && !ftruncate(mem, size) && !fcntl(mem, F_ADD_SEALS, F_SEAL_SHRINK), "memfd");
   int dev = open("/dev/udmabuf", O_RDWR);
   struct udmabuf_create create = {.memfd = mem, .flags = UDMABUF_FLAGS_CLOEXEC, .size = size};
   int fd = dev < 0 ? -1 : ioctl(dev, UDMABUF_CREATE, &create);
   need(fd >= 0, "udmabuf");
   *map = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, mem, 0);
   need(*map != MAP_FAILED, "mmap");
   return fd;
}

static void fill(uint32_t *map, uint32_t color)
{
   for (int i = 0; i < W * H; i++)
      map[i] = color;
}

static GLuint import(EGLDisplay dpy, int fd)
{
   PFNEGLCREATEIMAGEKHRPROC create = (void *)eglGetProcAddress("eglCreateImageKHR");
   PFNGLEGLIMAGETARGETTEXTURE2DOESPROC target =
      (void *)eglGetProcAddress("glEGLImageTargetTexture2DOES");
   const EGLint attribs[] = {EGL_WIDTH, W, EGL_HEIGHT, H, EGL_LINUX_DRM_FOURCC_EXT, FOURCC_ABGR8888,
      EGL_DMA_BUF_PLANE0_FD_EXT, fd, EGL_DMA_BUF_PLANE0_OFFSET_EXT, 0,
      EGL_DMA_BUF_PLANE0_PITCH_EXT, W * 4, EGL_NONE};
   EGLImageKHR image = create(dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, attribs);
   need(image != EGL_NO_IMAGE_KHR, "import");
   GLuint tex;
   glGenTextures(1, &tex);
   glBindTexture(GL_TEXTURE_2D, tex);
   glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
   glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
   target(GL_TEXTURE_2D, image);
   need(!glGetError(), "image target");
   return tex;
}

static GLuint shader(GLenum type, const char *text)
{
   GLuint id = glCreateShader(type);
   glShaderSource(id, 1, &text, NULL);
   glCompileShader(id);
   return id;
}

int main(int argc, char **argv)
{
   const int sole = argc > 1 && atoi(argv[1]);
   PFNEGLGETPLATFORMDISPLAYEXTPROC display = (void *)eglGetProcAddress("eglGetPlatformDisplayEXT");
   EGLDisplay dpy = display(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, NULL);
   need(eglInitialize(dpy, NULL, NULL) && eglBindAPI(EGL_OPENGL_ES_API), "display");
   EGLContext ctx = eglCreateContext(dpy, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT,
                                     (EGLint[]){EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE});
   need(eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx), "context");
   printf("%s\n", glGetString(GL_RENDERER));

   GLuint program = glCreateProgram();
   glAttachShader(program, shader(GL_VERTEX_SHADER,
      "attribute vec2 p; varying vec2 t; void main() { t = p * .5 + .5; gl_Position = vec4(p, 0., 1.); }"));
   glAttachShader(program, shader(GL_FRAGMENT_SHADER,
      "precision mediump float; varying vec2 t; uniform sampler2D s; void main() { gl_FragColor = texture2D(s, t); }"));
   glBindAttribLocation(program, 0, "p");
   glLinkProgram(program);
   glUseProgram(program);
   const float quad[] = {-1, -1, 1, -1, -1, 1, 1, 1};
   glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, quad);
   glEnableVertexAttribArray(0);

   uint32_t *output, *client;
   GLuint output_tex = import(dpy, shared(&output)), client_tex = import(dpy, shared(&client));
   GLuint fbo;
   glGenFramebuffers(1, &fbo);
   glBindFramebuffer(GL_FRAMEBUFFER, fbo);
   glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, output_tex, 0);
   need(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE, "framebuffer");
   glViewport(0, 0, W, H);
   glBindTexture(GL_TEXTURE_2D, client_tex);

   /* The first partial draw keeps what the buffer already held. */
   fill(output, GREEN);
   fill(client, RED);
   glEnable(GL_SCISSOR_TEST);
   glScissor(0, 0, W / 2, H);
   glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
   glFinish();
   check("first frame, drawn half", output[0], RED);
   check("first frame, untouched half", output[W - 1], GREEN);

   /* A client buffer is read again after the client changes it. */
   fill(client, BLUE);
   glScissor(0, 0, W / 4, H);
   glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
   glFinish();
   check("second frame, new client content", output[0], BLUE);
   check("second frame, kept from the first", output[W / 4 + 1], RED);
   check("second frame, untouched half", output[W - 1], GREEN);

   /* Another writer's change survives unless this process is the only writer. */
   output[W - 1] = BLUE;
   glClearColor(1, 0, 0, 1);
   glClear(GL_COLOR_BUFFER_BIT);
   glFinish();
   check("third frame, cleared part", output[0], RED);
   check("third frame, another writer's pixel", output[W - 1], sole ? GREEN : BLUE);
   return failures != 0;
}
