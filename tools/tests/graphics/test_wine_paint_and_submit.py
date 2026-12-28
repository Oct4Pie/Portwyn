"""Run the patched parts of Wine's paint count and vkQueueSubmit."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

PATCHES = Path(__file__).resolve().parents[3] / 'patches/proton-exp11'


def hunks(name):
    """The new text of each hunk."""
    diff = (PATCHES / name).read_text()
    return ['\n'.join(line[1:] for line in hunk.splitlines()[1:] if not line.startswith('-'))
            for hunk in re.split(r'^@@ ', diff[diff.index('\n@@ '):], flags=re.MULTILINE)[1:]]


def run(source):
    with tempfile.TemporaryDirectory() as directory:
        exe = Path(directory) / 'test'
        subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-Wno-unused-variable', '-fsanitize=address',
                        '-g', '-x', 'c', '-', '-o', exe], input=source, text=True, check=True)
        return subprocess.run([exe], capture_output=True, text=True, timeout=60,
                              env=os.environ | {'ASAN_OPTIONS': 'detect_leaks=0'})


class PaintAndSubmit(unittest.TestCase):
    def test_an_internal_paint_is_counted_once(self):
        hunk, = hunks('0060-wine-internal-paint-count.patch')
        body = hunk[hunk.index('    if (!win) return 0;'):hunk.index('\n}')]
        result = run(PAINT + body + '\n}\n' + PAINT_CHECK)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_added_semaphores_keep_their_values(self):
        text = '\n'.join(hunks('0061-wine-keyed-mutex-semaphore-values.patch'))
        for kind in ('wait', 'signal'):
            title = kind.capitalize()
            start = text.index(f'            if (!({kind}_semaphores = mem_alloc(')
            stop = text.index(f'            if (convert_{kind}s)', start)
            added = text.index(f'            for (uint32_t j = 0; j < {kind}_count; j++)'
                               if kind == 'signal' else '            {\n                wait_semaphores[', stop)
            end = text.index(f'timeline->p{title}SemaphoreValues = values;', added)
            loop = '' if kind == 'signal' else 'for (uint32_t j = 0; j < wait_count; j++)\n'
            body = (text[start:stop] + loop + text[added:end]
                    + f'timeline->p{title}SemaphoreValues = values;')
            with self.subTest(kind=kind):
                result = run(SUBMIT.replace('KIND', kind).replace('TITLE', title).replace('BODY', body))
                self.assertEqual(result.returncode, 0, result.stderr)


PAINT = r"""
#include <assert.h>
#define PAINT_INTERNAL 1
struct window { unsigned paint_flags; int handle; };
static int count;
static void inc_window_paint_count(struct window *win, int incr) { count += incr; }
static int find_window_to_repaint(struct window *win) {
"""

PAINT_CHECK = r"""
int main(void) {
    struct window win = { PAINT_INTERNAL | 4, 7 };
    count = 1;
    assert(find_window_to_repaint(&win) == 7 && count == 0 && win.paint_flags == 4);
    /* Only an update region is left: painting it lowers the count elsewhere. */
    count = 1;
    assert(find_window_to_repaint(&win) == 7 && count == 1);
}
"""

SUBMIT = r"""
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define min(a, b) ((a) < (b) ? (a) : (b))
typedef uint64_t VkSemaphore;
struct info { VkSemaphore semaphore; uint64_t value; uint32_t stageMask; };
struct submit { uint32_t KINDSemaphoreCount; const VkSemaphore *pTITLESemaphores; };
struct timeline { uint32_t KINDSemaphoreValueCount; const uint64_t *pTITLESemaphoreValues; };
static void *mem_alloc(int *pool, size_t size) { return memset(malloc(size), 0xee, size); }
static void check(uint32_t own, uint32_t given, uint32_t KIND_count) {
    static const VkSemaphore semaphores[] = {1, 2, 3};
    static const uint64_t own_values[] = {11, 12, 13};
    static const struct info KIND_infos[] = {{101, 201, 301}, {102, 202, 302}};
    struct submit storage = {own, semaphores}, *submit = &storage;
    struct timeline times = {given, given ? own_values : NULL}, *timeline = &times;
    VkSemaphore *KIND_semaphores;
    uint32_t wait_stages[5];
    uint64_t *values;
    int pool;
BODY
    assert(submit->KINDSemaphoreCount == own + KIND_count);
    assert(timeline->KINDSemaphoreValueCount == own + KIND_count);
    for (uint32_t i = 0; i < own; i++)
        assert(timeline->pTITLESemaphoreValues[i] == (i < given ? own_values[i] : 0));
    for (uint32_t i = 0; i < KIND_count; i++)
        assert(KIND_semaphores[own + i] == 101 + i && timeline->pTITLESemaphoreValues[own + i] == 201 + i);
    return;
failed:
    abort();
}
int main(void) {
    for (uint32_t own = 0; own < 4; own++)
        for (uint32_t given = 0; given <= own; given++)
            for (uint32_t added = 0; added < 3; added++)
                if (own + added) check(own, given, added);
}
"""


if __name__ == '__main__':
    unittest.main()
