/* Imports shared-memory frames with good and bad layouts into the Apple OpenGL renderer. */
#include "vrend/vrend_cgl.m"

static int failures;

static void import(int fd, const char *name, uint64_t size, uint32_t offset, uint32_t stride,
                   unsigned width, unsigned height, int accept)
{
    const unsigned formats[] = {VIRGL_FORMAT_B8G8R8A8_UNORM, VIRGL_FORMAT_R8G8B8A8_UNORM};
    for (unsigned i = 0; i < 2; i++) {
        void *surface = NULL, *texture = NULL, *state = NULL;
        const int result = virgl_cgl_import_shm(fd, size, offset, stride, width, height,
                                                formats[i], &surface, &texture, &state);
        if ((result == 0) != accept) {
            printf("FAIL %s: format %u result %d\n", name, formats[i], result);
            failures++;
        }
    }
}

int main(void)
{
    @autoreleasepool {
        const CGLPixelFormatAttribute attributes[] = {
            kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_GL4_Core, 0};
        CGLPixelFormatObj pixels;
        CGLContextObj context;
        GLint count;
        if (CGLChoosePixelFormat(attributes, &pixels, &count) || CGLCreateContext(pixels, NULL, &context))
            return 3;
        CGLSetCurrentContext(context);
        GLuint rectangle;
        glGenTextures(1, &rectangle);
        glBindTexture(GL_TEXTURE_RECTANGLE, rectangle);
        FILE *file = tmpfile();
        if (!file || ftruncate(fileno(file), 1 << 20))
            return 2;
        const int fd = fileno(file);
        import(fd, "tight", 1 << 20, 0, 1024, 256, 256, 1);
        import(fd, "padded", 1 << 20, 256, 2048, 256, 256, 1);
        import(fd, "short row", 1 << 20, 0, 256, 256, 256, 0);
        import(fd, "no width", 1 << 20, 0, 1024, 0, 256, 0);
        import(fd, "wrapping row", 1 << 20, 0, 64, 0x40000010, 16, 0);
        import(fd, "past the blob", 1 << 18, 256, 1024, 256, 256, 0);
        import(fd, "larger than the file", 1 << 21, 0, 4096, 256, 256, 0);
        if (!failures)
            puts("frame layouts passed");
    }
    return failures != 0;
}
