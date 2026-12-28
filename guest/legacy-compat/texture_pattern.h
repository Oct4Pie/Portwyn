/* A 2x2 texture whose texels all differ, drawn over a 64x64 target:
 *     red  green
 *     blue yellow
 * One colour, or a symmetric one such as magenta, looks right with swapped
 * channels, upside down, mirrored, or with one texel or row repeated. */
#ifndef PORTWYN_TEXTURE_PATTERN_H
#define PORTWYN_TEXTURE_PATTERN_H

#include <inttypes.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

enum { PORTWYN_PATTERN_TARGET = 64 };

static const uint8_t portwyn_pattern[2][2][4] = {
    {{255, 0, 0, 255}, {0, 255, 0, 255}},
    {{0, 0, 255, 255}, {255, 255, 0, 255}},
};

/* `bgra` is the byte order of D3DFMT_A8R8G8B8 in memory. */
static inline void portwyn_pattern_texel(uint8_t *out, unsigned x, unsigned y, int bgra)
{
    const uint8_t *texel = portwyn_pattern[y][x];
    out[0] = texel[bgra ? 2 : 0];
    out[1] = texel[1];
    out[2] = texel[bgra ? 0 : 2];
    out[3] = texel[3];
}

/* Compare every pixel of the target and print `marker` if they match; `pitch` may be negative for a bottom-up image. */
static inline int portwyn_check_pattern(const char *marker, const void *top, ptrdiff_t pitch, int bgra)
{
    uint64_t hash = UINT64_C(14695981039346656037);
    unsigned x, y, channel;

    for (y = 0; y < PORTWYN_PATTERN_TARGET; ++y) {
        for (x = 0; x < PORTWYN_PATTERN_TARGET; ++x) {
            const uint8_t *pixel = (const uint8_t *)top + (ptrdiff_t)y * pitch + x * 4;
            const uint8_t *want = portwyn_pattern[y * 2 / PORTWYN_PATTERN_TARGET][x * 2 / PORTWYN_PATTERN_TARGET];
            const uint8_t rgba[4] = {pixel[bgra ? 2 : 0], pixel[1], pixel[bgra ? 0 : 2], pixel[3]};
            for (channel = 0; channel < 4; ++channel) {
                if (rgba[channel] != want[channel]) {
                    fprintf(stderr, "PORTWYN_TEXTURE_FAILED:x=%u y=%u rgba=%u,%u,%u,%u want=%u,%u,%u,%u\n",
                            x, y, rgba[0], rgba[1], rgba[2], rgba[3], want[0], want[1], want[2], want[3]);
                    return 0;
                }
                hash = (hash ^ rgba[channel]) * UINT64_C(1099511628211);
            }
        }
    }
    printf("%s:pixels=%u hash=%016" PRIx64 "\n", marker,
           PORTWYN_PATTERN_TARGET * PORTWYN_PATTERN_TARGET, hash);
    return 1;
}

#endif
