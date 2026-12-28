/* Shader text that used to write past the translator's tables. Each call prints one line. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "tgsi/tgsi_text.h"
#include "vrend/vrend_shader.h"
#include "vrend/vrend_strbuf.h"

static const struct vrend_shader_cfg cfg = {
    .glsl_version = 410, .max_draw_buffers = 8, .use_core_profile = 1,
    .use_integer = 1, .has_gpu_shader5 = 1,
};
static struct vrend_shader_key key;
static struct vrend_shader_info info;
static struct vrend_variable_shader_info variant;

static struct tgsi_token *parse(const char *text)
{
    struct tgsi_token *tokens = calloc(16384, sizeof(*tokens));
    if (!tokens || !tgsi_text_translate(text, tokens, 16384)) {
        puts("parse failed");
        exit(3);
    }
    return tokens;
}

static bool convert(const char *text)
{
    struct vrend_strarray shader;
    strarray_alloc(&shader, 3);
    return vrend_convert_shader(NULL, &cfg, parse(text), 0, &key, &info, &variant, &shader);
}

int main(int argc, char **argv)
{
    if (argc != 3)
        return 2;
    const char *test = argv[1];
    const int n = atoi(argv[2]);
    static char text[65536];
    char *p = text;
    bool ok;

    alarm(20);
    if (!strcmp(test, "missing-inputs")) {
        p += sprintf(p, "FRAG\n");
        for (int i = 0; i < n; i++)
            p += sprintf(p, "DCL IN[%d], COLOR[%d], PERSPECTIVE\n", i, i);
        sprintf(p, "DCL OUT[0], COLOR\n  0: MOV OUT[0], IN[0]\n  1: END\n");
        key.in_generic_expected_mask = 0xff;
        ok = convert(text);
        printf("%d inputs=%d\n", ok, info.num_inputs);
    } else if (!strcmp(test, "color-index")) {
        sprintf(text, "FRAG\nDCL IN[0], COLOR[%d], PERSPECTIVE\nDCL OUT[0], COLOR\n"
                      "  0: MOV OUT[0], IN[0]\n  1: END\n", n);
        if (!convert(text))
            return 4;
        key.fs_info = variant.fs_info;
        key.color_two_side = 1;
        memset(&info, 0, sizeof(info));
        memset(&variant, 0, sizeof(variant));
        ok = convert("VERT\nDCL IN[0]\nDCL OUT[0], POSITION\n"
                     "  0: MOV OUT[0], IN[0]\n  1: END\n");
        printf("%d\n", ok);
    } else if (!strcmp(test, "fragment-outputs")) {
        p += sprintf(p, "FRAG\nDCL IN[0], COLOR, PERSPECTIVE\n");
        for (int i = 0; i < n; i++)
            p += sprintf(p, "DCL OUT[%d], COLOR[%d]\n", i, i);
        sprintf(p, "  0: MOV OUT[0], IN[0]\n  1: END\n");
        ok = convert(text);
        printf("%d samplers=%x images=%x\n", ok, info.samplers_used_mask, info.images_used_mask);
    } else if (!strcmp(test, "input-order")) {
        key.require_input_arrays = 1;
        sprintf(text, "FRAG\nDCL IN[0], GENERIC[1], PERSPECTIVE\n"
                      "DCL IN[%d], GENERIC[5], PERSPECTIVE\nDCL OUT[0], COLOR\n"
                      "  0: MOV OUT[0], IN[0]\n  1: END\n", n);
        ok = convert(text);
        printf("%d\n", ok);
    } else if (!strcmp(test, "stream-output")) {
        info.so_info.num_outputs = 1;
        info.so_info.output[0].register_index = n;
        info.so_info.output[0].num_components = 4;
        ok = convert("VERT\nDCL IN[0]\nDCL OUT[0], POSITION\nDCL OUT[1], GENERIC[0]\n"
                     "  0: MOV OUT[0], IN[0]\n  1: MOV OUT[1], IN[0]\n  2: END\n");
        printf("%d\n", ok);
    } else if (!strcmp(test, "passthrough")) {
        struct vrend_shader_cfg gles = cfg;
        gles.use_gles = 1;
        gles.glsl_version = 320;
        p += sprintf(p, "VERT\nDCL IN[0]\nDCL OUT[0], POSITION\n");
        for (int i = 1; i < n; i++)
            p += sprintf(p, "DCL OUT[%d], GENERIC[%d]\n", i, i % 60);
        sprintf(p, "  0: MOV OUT[0], IN[0]\n  1: END\n");
        const float level[6] = {1, 1, 1, 1, 1, 1};
        struct vrend_strarray shader;
        strarray_alloc(&shader, 3);
        ok = vrend_shader_create_passthrough_tcs(NULL, &gles, parse(text), &key, level,
                                                 &info, &shader, 3);
        printf("%d\n", ok);
    } else {
        return 2;
    }
    return 0;
}
