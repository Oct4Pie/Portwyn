/* OpenGL on Zink, drawn as an old game and as WineD3D draw it. Every picture
 * is the four-colour pattern except the two tests that WineD3D runs when it
 * starts, which also decide whether Wine's vkd3d gets a window. */
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <string.h>
#include "texture_pattern.h"

#define GL(name) ((__typeof__(&name))eglGetProcAddress(#name))
#define VERSION "#version 150\n"

static EGLDisplay display;
static EGLSurface surface;
static EGLConfig config;

static int make_context(int core) {
    EGLint attributes[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 2, EGL_NONE};
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, core ? attributes : NULL);
    if (!eglMakeCurrent(display, surface, surface, context)) return 0;
    printf("%s, OpenGL %s\n", GL(glGetString)(GL_RENDERER), GL(glGetString)(GL_VERSION));
    return 1;
}

static int check_picture(const char *marker) {
    static uint8_t pixels[64][64][4];
    GL(glReadPixels)(0, 0, 64, 64, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    GLenum error = GL(glGetError)();
    if (error) fprintf(stderr, "PORTWYN_ROUTE_FAILED:%s error=%#x\n", marker, error);
    return portwyn_check_pattern(marker, pixels, sizeof(pixels[0]), 0) && !error;
}

static void pattern_texture(void) {
    GLuint texture;
    GL(glGenTextures)(1, &texture);
    GL(glBindTexture)(GL_TEXTURE_2D, texture);
    GL(glTexImage2D)(GL_TEXTURE_2D, 0, GL_RGBA8, 2, 2, 0, GL_RGBA, GL_UNSIGNED_BYTE, portwyn_pattern);
    GL(glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    GL(glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    GL(glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    GL(glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
}

static void render_target(int width, int height) {
    GLuint texture, framebuffer;
    GL(glGenTextures)(1, &texture);
    GL(glBindTexture)(GL_TEXTURE_2D, texture);
    GL(glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, 0);
    GL(glTexImage2D)(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, NULL);
    GL(glGenFramebuffers)(1, &framebuffer);
    GL(glBindFramebuffer)(GL_FRAMEBUFFER, framebuffer);
    GL(glFramebufferTexture2D)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    GL(glViewport)(0, 0, width, height);
}

static void use_program(const char *vertex, const char *geometry, const char *fragment, const char *captured) {
    const char *sources[] = {vertex, geometry, fragment};
    const GLenum stages[] = {GL_VERTEX_SHADER, GL_GEOMETRY_SHADER, GL_FRAGMENT_SHADER};
    GLuint program = GL(glCreateProgram)();
    GLint linked = 0;
    for (int i = 0; i < 3; i++) {
        if (!sources[i]) continue;
        GLuint shader = GL(glCreateShader)(stages[i]);
        GL(glShaderSource)(shader, 1, &sources[i], NULL);
        GL(glCompileShader)(shader);
        GL(glAttachShader)(program, shader);
    }
    if (captured) GL(glTransformFeedbackVaryings)(program, 1, &captured, GL_INTERLEAVED_ATTRIBS);
    GL(glBindAttribLocation)(program, 0, "position");
    GL(glBindAttribLocation)(program, 1, "coord");
    GL(glLinkProgram)(program);
    GL(glGetProgramiv)(program, GL_LINK_STATUS, &linked);
    if (!linked) fprintf(stderr, "PORTWYN_ROUTE_FAILED:link\n");
    GL(glUseProgram)(program);
}

static void vertices(const void *data, size_t size, int position_components, int stride) {
    GLuint buffer;
    GL(glGenBuffers)(1, &buffer);
    GL(glBindBuffer)(GL_ARRAY_BUFFER, buffer);
    GL(glBufferData)(GL_ARRAY_BUFFER, size, data, GL_STREAM_DRAW);
    GL(glVertexAttribPointer)(0, position_components, GL_FLOAT, GL_FALSE, stride, NULL);
    GL(glVertexAttribPointer)(1, 2, GL_FLOAT, GL_FALSE, stride, (void *)(position_components * sizeof(float)));
    GL(glEnableVertexAttribArray)(0);
    GL(glEnableVertexAttribArray)(1);
}

static int fixed_function(int flat) {
    pattern_texture();
    GL(glViewport)(0, 0, 64, 64);
    GL(glClearColor)(0, 0, 0, 0);
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glShadeModel)(flat ? GL_FLAT : GL_SMOOTH);
    GL(glTexEnvi)(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, flat ? GL_MODULATE : GL_REPLACE);
    GL(glEnable)(GL_TEXTURE_2D);
    GL(glColor4f)(1, 1, 1, 1);
    GL(glBegin)(GL_TRIANGLE_STRIP);
    for (int i = 0; i < 4; i++) {
        GL(glTexCoord2f)(i % 2, i / 2);
        GL(glVertex2f)(i % 2 ? 1 : -1, i / 2 ? 1 : -1);
    }
    GL(glEnd)();
    return check_picture(flat ? "ZINK_FLAT_OK" : "ZINK_SMOOTH_OK");
}

/* Direct3D 8 and 9: window coordinates, and colours that may be flat. */
static int wined3d_9(int flat) {
    static const float quad[4][6] = {
        {-.5, -.5, .5, 1, 0, 0}, {63.5, -.5, .5, 1, 1, 0}, {-.5, 63.5, .5, 1, 0, 1}, {63.5, 63.5, .5, 1, 1, 1}};
    const char *smooth_vertex = VERSION
        "in vec4 position, coord; out vec4 texcoord[8]; out vec4 diffuse;\n"
        "void main() { gl_Position = vec4((position.xy + .5) / 32 - 1, position.z * 2 - 1, 1); gl_PointSize = 1;\n"
        "  diffuse = vec4(1); for (int i = 0; i < 8; i++) texcoord[i] = i == 0 ? coord : vec4(0); }";
    const char *flat_vertex = VERSION
        "in vec4 position, coord; out vec4 texcoord[8]; flat out vec4 diffuse;\n"
        "void main() { gl_Position = vec4((position.xy + .5) / 32 - 1, position.z * 2 - 1, 1); gl_PointSize = 1;\n"
        "  diffuse = vec4(1); for (int i = 0; i < 8; i++) texcoord[i] = i == 0 ? coord : vec4(0); }";
    const char *smooth_fragment = VERSION
        "uniform sampler2D image; in vec4 texcoord[8]; in vec4 diffuse; out vec4 color;\n"
        "void main() { color = texture(image, texcoord[0].xy) * diffuse; }";
    const char *flat_fragment = VERSION
        "uniform sampler2D image; in vec4 texcoord[8]; flat in vec4 diffuse; out vec4 color;\n"
        "void main() { color = texture(image, texcoord[0].xy) * diffuse; }";
    use_program(flat ? flat_vertex : smooth_vertex, NULL, flat ? flat_fragment : smooth_fragment, NULL);
    vertices(quad, sizeof(quad), 4, sizeof(quad[0]));
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    return check_picture(flat ? "ZINK_D3D9_FLAT_OK" : "ZINK_D3D9_OK");
}

static const char *plain_fragment = VERSION
    "uniform sampler2D image; in vec4 uv; out vec4 color; void main() { color = texture(image, uv.xy); }";

/* Direct3D 11: no vertex buffer, and a constant buffer. */
static int wined3d_11(void) {
    static const float constants[] = {2, 2, -1, -1};
    GLuint buffer;
    use_program(VERSION
        "layout(std140) uniform constants { vec4 fixup; }; out vec4 uv;\n"
        "void main() { uv = vec4(gl_VertexID & 1, gl_VertexID >> 1, 0, 0);\n"
        "  gl_Position = vec4(uv.xy * fixup.xy + fixup.zw, 0, 1); }", NULL, plain_fragment, NULL);
    GL(glDisableVertexAttribArray)(0);
    GL(glDisableVertexAttribArray)(1);
    GL(glGenBuffers)(1, &buffer);
    GL(glBindBufferBase)(GL_UNIFORM_BUFFER, 0, buffer);
    GL(glBufferData)(GL_UNIFORM_BUFFER, sizeof(constants), constants, GL_STATIC_DRAW);
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    return check_picture("ZINK_D3D11_OK");
}

static const char *block_vertex = VERSION
    "in vec4 position, coord; out link { vec4 reg[2]; } o;\n"
    "void main() { gl_Position = vec4(position.xy, 0, 1); o.reg[0] = gl_Position; o.reg[1] = coord; }";
static const char *copy_triangle = VERSION
    "layout(triangles) in; layout(triangle_strip, max_vertices = 3) out;\n"
    "in link { vec4 reg[2]; } i[]; out vec4 uv;\n"
    "void main() { for (int n = 0; n < 3; n++) { uv = i[n].reg[1]; gl_Position = gl_in[n].gl_Position; EmitVertex(); }\n"
    "  EndPrimitive(); }";

static void capture_into(size_t size) {
    GLuint buffer;
    GL(glGenBuffers)(1, &buffer);
    GL(glBindBufferBase)(GL_TRANSFORM_FEEDBACK_BUFFER, 0, buffer);
    GL(glBufferData)(GL_TRANSFORM_FEEDBACK_BUFFER, size, NULL, GL_DYNAMIC_COPY);
}

/* Direct3D 10: points into a stream output buffer, then a geometry shader. */
static int wined3d_10(void) {
    static const float quad[4][4] = {{-1, -1, 0, 0}, {1, -1, 1, 0}, {-1, 1, 0, 1}, {1, 1, 1, 1}};
    float streamed[4][4] = {{0}};
    int stream_ok = 1;
    vertices(quad, sizeof(quad), 2, sizeof(quad[0]));
    use_program(block_vertex, VERSION
        "layout(points) in; layout(points, max_vertices = 1) out; in link { vec4 reg[2]; } i[]; out vec4 streamed;\n"
        "void main() { streamed = i[0].reg[0]; gl_Position = gl_in[0].gl_Position; EmitVertex(); }", NULL, "streamed");
    capture_into(sizeof(streamed));
    GL(glEnable)(GL_RASTERIZER_DISCARD);
    GL(glBeginTransformFeedback)(GL_POINTS);
    GL(glDrawArrays)(GL_POINTS, 0, 4);
    GL(glEndTransformFeedback)();
    GL(glDisable)(GL_RASTERIZER_DISCARD);
    GL(glGetBufferSubData)(GL_TRANSFORM_FEEDBACK_BUFFER, 0, sizeof(streamed), streamed);
    for (int i = 0; i < 4; i++)
        stream_ok &= streamed[i][0] == quad[i][0] && streamed[i][1] == quad[i][1] && streamed[i][2] == 0 &&
                     streamed[i][3] == 1;
    puts(stream_ok ? "ZINK_D3D10_STREAM_OK" : "PORTWYN_ROUTE_FAILED:stream output");

    use_program(block_vertex, copy_triangle, plain_fragment, NULL);
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    return check_picture("ZINK_D3D10_GEOMETRY_OK") && stream_ok;
}

/* The left half is captured as it is drawn. The right half follows in the same
 * pass after the capture ended and must not reach the buffer. */
static int capture_and_draw(void) {
    static const float halves[8][4] = {
        {-1, -1, 0, 0}, {0, -1, .5, 0}, {-1, 1, 0, 1}, {0, 1, .5, 1},
        {0, -1, .5, 0}, {1, -1, 1, 0}, {0, 1, .5, 1}, {1, 1, 1, 1}};
    float captured[6][4] = {{0}};
    int seen[4] = {0}, ok;
    vertices(halves, sizeof(halves), 2, sizeof(halves[0]));
    use_program(block_vertex, copy_triangle, plain_fragment, "uv");
    capture_into(sizeof(captured));
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glBeginTransformFeedback)(GL_TRIANGLES);
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    GL(glEndTransformFeedback)();
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 4, 4);
    ok = check_picture("ZINK_CAPTURED_DRAW_OK");
    GL(glGetBufferSubData)(GL_TRANSFORM_FEEDBACK_BUFFER, 0, sizeof(captured), captured);
    for (int i = 0; i < 6; i++)
        for (int k = 0; k < 4; k++) seen[k] += !memcmp(captured[i], &halves[k][2], 2 * sizeof(float));
    int capture_ok = seen[0] == 1 && seen[1] == 2 && seen[2] == 2 && seen[3] == 1;
    puts(capture_ok ? "ZINK_CAPTURE_OK" : "PORTWYN_ROUTE_FAILED:capture");
    return ok && capture_ok;
}

/* wined3d_adapter: which pixels a quad covers with a slightly offset viewport,
 * and a quad just over one pixel wide. */
static int wined3d_start(void) {
    uint32_t pixels[8][8] = {{0}};
    int ok = 1, covered = 0, clear = 0;
    float o = 1 / 128.f, low = (-1 + o) / 8, high = (1 + o) / 8;
    const float full[4][4] = {{-1, -1}, {1, -1}, {-1, 1}, {1, 1}};
    const float small[4][4] = {{low, low}, {high, low}, {low, high}, {high, high}};
    use_program(VERSION "in vec4 position; void main() { gl_Position = vec4(position.xy, 0, 1); }", NULL,
        VERSION "out vec4 color; void main() { color = vec4(1, 0, 0, 1); }", NULL);
    render_target(4, 1);
    GL(glClearColor)(1, 1, 1, 1);
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    GL(glViewportIndexedf)(0, -63.f / 128, -63.f / 128, 4, 1);
    vertices(full, sizeof(full), 2, sizeof(full[0]));
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    GL(glGetTexImage)(GL_TEXTURE_2D, 0, GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, pixels);
    for (int i = 0; i < 4; i++) ok &= pixels[0][i] == 0xffff0000;
    puts(ok ? "ZINK_WINED3D_VIEWPORT_OK" : "PORTWYN_ROUTE_FAILED:viewport");

    render_target(8, 8);
    GL(glClearColor)(0, 0, 1, 1);
    GL(glClear)(GL_COLOR_BUFFER_BIT);
    vertices(small, sizeof(small), 2, sizeof(small[0]));
    GL(glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
    GL(glGetTexImage)(GL_TEXTURE_2D, 0, GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, pixels);
    for (int i = 0; i < 64; i++) {
        covered += pixels[i / 8][i % 8] == 0xffff0000;
        clear += pixels[i / 8][i % 8] == 0xff0000ff;
    }
    puts(covered == 1 && clear == 63 ? "ZINK_WINED3D_FILL_OK" : "PORTWYN_ROUTE_FAILED:fill");
    return ok && covered == 1 && clear == 63;
}

int main(void) {
    const EGLint wanted[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
        EGL_ALPHA_SIZE, 8, EGL_NONE};
    const EGLint size[] = {EGL_WIDTH, 64, EGL_HEIGHT, 64, EGL_NONE};
    EGLint count = 0;
    GLuint array;
    int ok;
    setvbuf(stdout, NULL, _IOLBF, 0);
    display = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
    if (!eglInitialize(display, NULL, NULL) || !eglBindAPI(EGL_OPENGL_API) ||
            !eglChooseConfig(display, wanted, &config, 1, &count) || !count) {
        fprintf(stderr, "PORTWYN_ROUTE_FAILED:EGL %#x\n", eglGetError());
        return 1;
    }
    surface = eglCreatePbufferSurface(display, config, size);
    if (!make_context(0)) return 1;
    ok = fixed_function(0);
    ok &= fixed_function(1);

    if (!make_context(1)) return 1;
    GL(glGenVertexArrays)(1, &array);
    GL(glBindVertexArray)(array);
    GL(glProvokingVertex)(GL_FIRST_VERTEX_CONVENTION);
    render_target(64, 64);
    pattern_texture();
    ok &= wined3d_9(0);
    ok &= wined3d_9(1);
    ok &= wined3d_11();
    ok &= wined3d_10();
    ok &= capture_and_draw();
    ok &= wined3d_start();
    return !ok;
}
