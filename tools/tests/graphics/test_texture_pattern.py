"""The picture check the Direct3D and OpenGL test programs share must see a wrong picture."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
MAIN = r'''
#include "texture_pattern.h"
#include <assert.h>
#include <string.h>
#define N PORTWYN_PATTERN_TARGET
static uint8_t right[N][N + 8][4], image[N][N + 8][4];
static int check(int bgra) { return portwyn_check_pattern("TEST", image, sizeof(image[0]), bgra); }
#define WRONG(expression) do { \
    memcpy(image, right, sizeof(image)); \
    for (unsigned y = 0; y < N; ++y) for (unsigned x = 0; x < N; ++x) { \
        const uint8_t *from = right[y][x]; uint8_t *to = image[y][x]; (void)from; (void)to; expression; } \
    assert(!check(0)); } while (0)
int main(void)
{
    for (int bgra = 0; bgra < 2; ++bgra) {
        for (unsigned y = 0; y < N; ++y)
            for (unsigned x = 0; x < N; ++x)
                portwyn_pattern_texel(image[y][x], x * 2 / N, y * 2 / N, bgra);
        assert(check(bgra) && !check(!bgra));
        if (!bgra)
            memcpy(right, image, sizeof(right));
    }
    memcpy(image, right, sizeof(image));
    assert(!portwyn_check_pattern("TEST", image[N - 1], -(ptrdiff_t)sizeof(image[0]), 0));
    WRONG(memcpy(to, right[N - 1 - y][x], 4));  /* upside down */
    WRONG(memcpy(to, right[y][N - 1 - x], 4));  /* mirrored */
    WRONG(memcpy(to, right[x][y], 4));          /* transposed */
    WRONG(memcpy(to, right[0][x], 4));          /* one row repeated */
    WRONG(memcpy(to, right[0][0], 4));          /* one texel */
    WRONG(memcpy(to, right[y][x ? x - 1 : 0], 4)); /* a column off */
    WRONG(to[0] = to[1] = to[2] = 0);
    WRONG(if (x == 63 && y == 63) to[3] = 0);
    return 0;
}
'''


class TexturePatternTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
    def test_wrong_pictures_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            source, binary = Path(directory) / 'test.c', Path(directory) / 'test'
            source.write_text(MAIN)
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror',
                            '-I' + str(ROOT / 'guest/legacy-compat'), str(source), '-o', str(binary)], check=True)
            result = subprocess.run([str(binary)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            validator = (ROOT / 'tools/validation/run_proton_validation.py').read_text()
            self.assertIn(result.stdout.splitlines()[0].partition(':')[2], validator)


if __name__ == '__main__':
    unittest.main()
