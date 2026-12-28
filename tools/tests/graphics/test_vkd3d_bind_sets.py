"""Check the isolated legacy-set patch against every possible seven-set mask."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


PATCH = (
    Path(__file__).resolve().parents[3] / "patches/proton-exp11/0037-vkd3d-bind-consecutive-sets.patch"
)

TEST = r"""
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#define VK_CALL(call) call
#define TRACE(...) ((void)0)
#define N 7

static unsigned remaining, calls;
static unsigned vkd3d_bitmask_iter64(uint64_t *mask) {
    unsigned bit = __builtin_ctzll(*mask);
    *mask &= *mask - 1;
    return bit;
}

static void vkCmdBindDescriptorSets(int cmd, int point, int layout,
        unsigned first, unsigned count, const unsigned *sets, unsigned dynamic, void *offsets) {
    assert(cmd == 1 && point == 2 && layout == 3 && !dynamic && !offsets);
    assert(count && first + count <= N);
    ++calls;
    for (unsigned i = 0; i < count; ++i) {
        assert(remaining && __builtin_ctz(remaining) == (int)(first + i));
        assert(sets[i] == first + i + 100);
        remaining &= remaining - 1;
    }
}

int main(void) {
    struct bindings { uint64_t legacy_descriptor_set_dirty_mask; } b, *bindings = &b;
    struct list {
        struct { int vk_command_buffer; } cmd;
        struct { struct { unsigned vk_sets[N]; } sets; } descriptor_heap;
    } state, *list = &state;
    list->cmd.vk_command_buffer = 1;
    int vk_bind_point = 2, layout = 3;
    for (unsigned dirty = 0; dirty < (1u << N); ++dirty) {
        for (unsigned present = 0; present < (1u << N); ++present) {
            for (unsigned i = 0; i < N; ++i)
                list->descriptor_heap.sets.vk_sets[i] = present & (1u << i) ? 100 + i : 0;
            bindings->legacy_descriptor_set_dirty_mask = dirty;
            remaining = dirty & present;
            calls = 0;
            unsigned runs = __builtin_popcount(remaining & ~(remaining << 1));
            /* LOOP */
            assert(!remaining && !bindings->legacy_descriptor_set_dirty_mask && calls == runs);
        }
    }
}
"""


class LegacySets(unittest.TestCase):
    def test_sparse_and_consecutive_sets(self):
        hunk = PATCH.read_text().split("@@\n", 1)[1]
        body = "\n".join(line[1:] for line in hunk.splitlines() if not line.startswith("-"))
        loop, close = body.rsplit("\n", 1)
        self.assertEqual(close.strip(), "}")
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "test"
            subprocess.run(
                [
                    os.environ.get("CC", "cc"),
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-x",
                    "c",
                    "-",
                    "-o",
                    str(exe),
                ],
                input=TEST.replace("/* LOOP */", loop),
                text=True,
                check=True,
            )
            subprocess.run([exe], check=True, timeout=10)
