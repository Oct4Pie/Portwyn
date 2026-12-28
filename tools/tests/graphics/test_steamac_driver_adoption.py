"""Compile the adopted error paths without causing GPU loss or fd pressure."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.tests.graphics.patched_sources import have_venus_host, venus_host_file

ROOT = Path(__file__).resolve().parents[3]


def function(text, name, prefix="static"):
    start = text.index(name + "(")
    start = text.rfind(prefix, 0, start)
    return text[start:text.index("\n}\n", start) + 3]


def compile_run(directory, code):
    source = directory / "test.c"
    binary = directory / "test"
    source.write_text(code)
    subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                    str(source), "-o", str(binary)], check=True)
    return subprocess.run([str(binary)], capture_output=True, text=True, check=True)


class SteamacAdoptionTests(unittest.TestCase):
    @unittest.skipUnless(have_venus_host(), "needs cc and the pinned virglrenderer checkout")
    def test_refused_query_log_retains_result_and_identity(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            body = function(venus_host_file("src/venus/vkr_query_pool.c"), "vkr_dispatch_vkCreateQueryPool")
            code = r'''
#include <assert.h>
#include <stdbool.h>
#include <inttypes.h>
#include <stdio.h>
#define vkr_log(...) fprintf(stderr, __VA_ARGS__)
#define VK_OBJECT_TYPE_QUERY_POOL 12
typedef struct { int queryType; uint32_t queryCount, pipelineStatistics, flags; const void *pNext; } VkQueryPoolCreateInfo;
struct vn_dispatch_context { void *data; };
struct vn_command_vkCreateQueryPool { const VkQueryPoolCreateInfo *pCreateInfo; uintptr_t *pQueryPool; int ret; };
struct vkr_query_pool { uint32_t value_count, query_count; };
static struct vkr_query_pool pool;
static bool created;
static struct vkr_query_pool *vkr_query_pool_create_and_add(void *data, struct vn_command_vkCreateQueryPool *args)
{ (void)data; (void)args; return created ? &pool : NULL; }
static uint32_t vkr_query_get_value_count(const VkQueryPoolCreateInfo *info)
{ return info->pipelineStatistics == 0x10 ? 1 : 0; }
static uint64_t vkr_cs_handle_load_id(const void **p, int type)
{ assert(type == VK_OBJECT_TYPE_QUERY_POOL); return *(const uintptr_t *)p; }
''' + body + r'''
int main(void) {
 struct vn_dispatch_context dispatch = {0};
 VkQueryPoolCreateInfo info = {2,8192,0x10,0x20,(void *)1};
 uintptr_t id = 4574;
 struct vn_command_vkCreateQueryPool args = {&info,&id,-2};
 vkr_dispatch_vkCreateQueryPool(&dispatch,&args);
 assert(args.ret == -2 && id == 4574);
 created = true; vkr_dispatch_vkCreateQueryPool(&dispatch,&args);
 assert(pool.query_count == 8192 && pool.value_count == 1);
 created = false; args.pCreateInfo = NULL; vkr_dispatch_vkCreateQueryPool(&dispatch,&args);
 args.pCreateInfo = &info; args.pQueryPool = NULL; vkr_dispatch_vkCreateQueryPool(&dispatch,&args);
 return 0;
}
'''
            result = compile_run(directory, code)
            self.assertEqual(result.stderr.count("vkCreateQueryPool failed"), 1)
            for detail in ["VkResult -2", "query pool 4574", "type 2", "8192 queries",
                           "statistics 0x10", "flags 0x20", "with pNext"]:
                self.assertIn(detail, result.stderr)

    def test_unknown_metal_error_is_safe_in_release(self):
        checkout = Path(os.environ.get("PORTWYN_KOSMICKRISP_SOURCE_DIR",
                                      ROOT / "build/upstream/mesa-kosmickrisp-main"))
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            path = directory / "src/kosmickrisp/bridge/vk_to_mtl_map.c"
            path.parent.mkdir(parents=True)
            revision = "f5cb8ee032adabef599ae892ec4e42d796b84da9"
            path.write_bytes(subprocess.check_output([
                "git", "-C", str(checkout), "show", revision + ":src/kosmickrisp/bridge/vk_to_mtl_map.c"]))
            patch = next((ROOT / "patches/kosmickrisp").glob("0062-*.patch"))
            subprocess.run(["git", "apply", "--include=src/kosmickrisp/bridge/vk_to_mtl_map.c", str(patch)],
                           cwd=directory, check=True)
            types = subprocess.check_output([
                "git", "-C", str(checkout), "show", revision + ":src/kosmickrisp/bridge/mtl_types.h"], text=True)
            start = types.index("enum mtl_command_queue_error {")
            enum = types[start:types.index("};", start) + 2]
            body = function(path.read_text(), "mtl_command_queue_error_to_string", "const char *")
            code = "#define NDEBUG 1\n#include <string.h>\n" + enum + "\n" + body + r'''
int main(void) {
 if (strcmp(mtl_command_queue_error_to_string(MTL_COMMAND_QUEUE_ERROR_TIMEOUT),
            "MTL_COMMAND_QUEUE_ERROR_TIMEOUT")) return 1;
 if (strcmp(mtl_command_queue_error_to_string((enum mtl_command_queue_error)999),
            "unknown MTL4CommandQueueError")) return 2;
 return 0;
}
'''
            compile_run(directory, code)


if __name__ == "__main__":
    unittest.main()
