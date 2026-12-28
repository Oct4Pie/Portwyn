// SPDX-License-Identifier: MIT
// macOS GL 4.1 has no compute shaders. One row of integer fragments replaces a workgroup.
#define GL_SILENCE_DEPRECATION
#include <OpenGL/OpenGL.h>
#include <OpenGL/gl3.h>

struct Backend {
    const char *name = "gl41";
    CGLContextObj context{};
    GLuint program{}, vao{}, fbo{}, texture{};
    GLint parameters{};
    uint32_t output[words]{};
    GLsync fence{};
#ifdef PROBE_TIMESTAMPS
    GLuint timer{};
    double elapsed() {
        GLuint64 ns{};
        glGetQueryObjectui64v(timer, GL_QUERY_RESULT, &ns);
        REQUIRE(glGetError() == GL_NO_ERROR);
        return ns * .001;
    }
#endif

    void shader(GLenum stage, const char *source) {
        GLuint s = glCreateShader(stage);
        glShaderSource(s, 1, &source, nullptr);
        glCompileShader(s);
        GLint ok = 0;
        glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
        if (!ok) {
            char error[2048]{};
            glGetShaderInfoLog(s, sizeof(error), nullptr, error);
            std::fprintf(stderr, "%s\n", error);
            std::exit(2);
        }
        glAttachShader(program, s);
        glDeleteShader(s);
    }
    Backend() {
        CGLPixelFormatAttribute attr[] = {kCGLPFAOpenGLProfile,
            CGLPixelFormatAttribute(kCGLOGLPVersion_GL4_Core), kCGLPFAAccelerated, CGLPixelFormatAttribute(0)};
        CGLPixelFormatObj format{};
        GLint n = 0;
        REQUIRE(CGLChoosePixelFormat(attr, &format, &n) == kCGLNoError && n);
        REQUIRE(CGLCreateContext(format, nullptr, &context) == kCGLNoError);
        CGLReleasePixelFormat(format);
        REQUIRE(CGLSetCurrentContext(context) == kCGLNoError);
        std::fprintf(stderr, "GPU=%s GL=%s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));
        program = glCreateProgram();
        shader(GL_VERTEX_SHADER, R"(#version 410 core
            void main() {
                vec2 p[3] = vec2[3](vec2(-1,-1), vec2(3,-1), vec2(-1,3));
                gl_Position = vec4(p[gl_VertexID], 0, 1);
            })");
        shader(GL_FRAGMENT_SHADER, R"(#version 410 core
            uniform uvec2 params;
            layout(location=0) out uint result;
            void main() {
                uint x = params.x + uint(gl_FragCoord.x) + uint(gl_FragCoord.y) * 64u;
                for (uint i = 0u; i < params.y; ++i)
                    x = (x ^ (x >> 13)) * 1664525u + 1013904223u;
                result = x;
            })");
        glLinkProgram(program);
        GLint ok = 0;
        glGetProgramiv(program, GL_LINK_STATUS, &ok);
        REQUIRE(ok);
        glUseProgram(program);
        parameters = glGetUniformLocation(program, "params");
        REQUIRE(parameters >= 0);
        glGenVertexArrays(1, &vao);
        glBindVertexArray(vao);
        glGenTextures(1, &texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_R32UI, lanes, tiles, 0, GL_RED_INTEGER, GL_UNSIGNED_INT, nullptr);
        glGenFramebuffers(1, &fbo);
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
        REQUIRE(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
#ifdef PROBE_TIMESTAMPS
        GLint bits = 0;
        glGetQueryiv(GL_TIME_ELAPSED, GL_QUERY_COUNTER_BITS, &bits);
        REQUIRE(bits > 0);
        glGenQueries(1, &timer);
#endif
        REQUIRE(glGetError() == GL_NO_ERROR);
    }

    void reset() {}
    void record(unsigned, unsigned first, unsigned count, unsigned seed, unsigned rounds, bool) {
#ifdef PROBE_TIMESTAMPS
        if (!first) glBeginQuery(GL_TIME_ELAPSED, timer);
#endif
        glUniform2ui(parameters, seed, rounds);
        for (unsigned j = first; j < first + count; ++j) {
            glViewport(0, j, lanes, 1);
            glDrawArrays(GL_TRIANGLES, 0, 3);
        }
#ifdef PROBE_TIMESTAMPS
        if (first + count == tiles) glEndQuery(GL_TIME_ELAPSED);
#endif
    }
    void submit(unsigned, bool drain) {
        if (drain) fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
        glFlush();
    }
    void wait() {
        auto s = glClientWaitSync(fence, 0, 10000000000ull);
        REQUIRE(s == GL_ALREADY_SIGNALED || s == GL_CONDITION_SATISFIED);
        glDeleteSync(fence);
    }
    const uint32_t *read() {
        glReadPixels(0, 0, lanes, tiles, GL_RED_INTEGER, GL_UNSIGNED_INT, output);
        REQUIRE(glGetError() == GL_NO_ERROR);
        return output;
    }
    ~Backend() {
#ifdef PROBE_TIMESTAMPS
        glDeleteQueries(1, &timer);
#endif
        glDeleteFramebuffers(1, &fbo);
        glDeleteTextures(1, &texture);
        glDeleteVertexArrays(1, &vao);
        glDeleteProgram(program);
        CGLSetCurrentContext(nullptr);
        CGLReleaseContext(context);
    }
};
