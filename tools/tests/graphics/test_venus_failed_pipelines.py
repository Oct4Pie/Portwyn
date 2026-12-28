"""Exercise patched generated object helpers and the real decoder lookup."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import ast
from pathlib import Path
import subprocess
import tempfile
import unittest

from tools.tests.graphics.patched_sources import have_venus_host, venus_host_file

ROOT = Path(__file__).resolve().parents[3]


def function(text, name):
    start = text.index(name + "(")
    start = text.rfind("static", 0, start)
    return text[start:text.index("\n}\n", start) + 3]


class FailedPipelineTests(unittest.TestCase):
    @unittest.skipUnless(have_venus_host(), "needs cc and the pinned virglrenderer checkout")
    def test_null_bind_never_reaches_driver(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            text = venus_host_file("src/venus/vkr_command_buffer.c")
            macro = text[text.index("#define VKR_CMD_CALL"):text.index("static void")]
            bodies = "\n".join(function(text, name) for name in (
                "vkr_dispatch_vkCmdBindPipeline", "vkr_dispatch_vkCmdDraw", "vkr_dispatch_vkEndCommandBuffer"))
            bodies += function(venus_host_file('src/venus/vkr_queue.c'), 'vkr_pipeline_failure_result')
            code = r'''
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdatomic.h>
#include <stdbool.h>
#define UNUSED __attribute__((unused))
#define TRACE_FUNC() ((void)0)
#define VK_NULL_HANDLE 0
#define VK_ERROR_DEVICE_LOST (-4)
#define VK_SUCCESS 0
#define VK_COMMAND_GENERATE_REPLY_BIT_EXT 1
typedef int VkResult;
#define vkr_log(...) fprintf(stderr, __VA_ARGS__)
struct vkr_context { unsigned ctx_id; };
struct vkr_cs_decoder { unsigned command_flags; };
struct vn_dispatch_context { struct vkr_context *data; struct vkr_cs_decoder *decoder; };
struct vn_device_proc_table {
 void (*CmdBindPipeline)(uintptr_t,int,uintptr_t);
 void (*CmdDraw)(uintptr_t,unsigned,unsigned,unsigned,unsigned);
 int (*EndCommandBuffer)(uintptr_t);
};
struct vkr_device { struct vn_device_proc_table proc_table; atomic_bool pipeline_failed; };
struct vkr_command_buffer { struct vkr_device *device; };
struct vkr_pipeline { struct { struct { uintptr_t pipeline; } handle; } base; };
struct vn_command_vkCmdBindPipeline { uintptr_t commandBuffer,pipeline; int pipelineBindPoint; };
struct vn_command_vkCmdDraw { uintptr_t commandBuffer; unsigned vertexCount,instanceCount,firstVertex,firstInstance; };
struct vn_command_vkEndCommandBuffer { uintptr_t commandBuffer; int ret; };
static struct vkr_command_buffer *vkr_command_buffer_from_handle(uintptr_t h) { return (void *)h; }
static struct vkr_pipeline *vkr_pipeline_from_handle(uintptr_t h) { return (void *)h; }
#define vn_replace_vkCmdBindPipeline_args_handle(args) ((void)args)
#define vn_replace_vkCmdDraw_args_handle(args) ((void)args)
#define vn_replace_vkEndCommandBuffer_args_handle(args) ((void)args)
static int binds,draws,ends,end_result,lost;
static void vkr_context_report_device_lost(struct vkr_context *ctx) { assert(ctx->ctx_id==17);lost++; }
static void bind(uintptr_t c,int b,uintptr_t p) { (void)c;(void)b;assert(p);binds++; }
static void draw(uintptr_t c,unsigned a,unsigned b,unsigned d,unsigned e) { (void)c;(void)a;(void)b;(void)d;(void)e;draws++; }
static int end(uintptr_t c) { (void)c;ends++;return end_result; }
''' + macro + bodies + r'''
int main(void) {
 struct vkr_context ctx={17}; struct vkr_cs_decoder dec={0}; struct vn_dispatch_context dispatch={&ctx,&dec};
 struct vkr_device bad={{bind,draw,end},false},good={{bind,draw,end},false};
 struct vkr_command_buffer cb={&bad},other={&good};
 struct vn_command_vkCmdBindPipeline args={(uintptr_t)&cb,0,0};
 struct vn_command_vkCmdDraw d={(uintptr_t)&cb,3,1,0,0};
 struct vn_command_vkEndCommandBuffer e={(uintptr_t)&cb,0};
 vkr_dispatch_vkCmdBindPipeline(&dispatch,&args);
 vkr_dispatch_vkCmdDraw(&dispatch,&d);vkr_dispatch_vkEndCommandBuffer(&dispatch,&e);
 assert(atomic_load(&bad.pipeline_failed) && !binds && !draws && !ends && e.ret==-4 && lost==1);
 vkr_dispatch_vkCmdBindPipeline(&dispatch,&args);assert(lost==1);
 struct vkr_pipeline valid={{{123}}},failed={{{0}}};
 args.pipeline=(uintptr_t)&valid;vkr_dispatch_vkCmdBindPipeline(&dispatch,&args);assert(!binds);
 args.commandBuffer=(uintptr_t)&other;d.commandBuffer=(uintptr_t)&other;e.commandBuffer=(uintptr_t)&other;
 vkr_dispatch_vkCmdBindPipeline(&dispatch,&args);vkr_dispatch_vkCmdDraw(&dispatch,&d);vkr_dispatch_vkEndCommandBuffer(&dispatch,&e);
 assert(!atomic_load(&good.pipeline_failed) && binds==1 && draws==1 && ends==1 && !e.ret);
 args.pipeline=(uintptr_t)&failed;vkr_dispatch_vkCmdBindPipeline(&dispatch,&args);
 assert(atomic_load(&good.pipeline_failed) && binds==1 && lost==2);
 /* A failed recording nobody waits for loses the device; an answered one is the guest's to handle. */
 for (int reply=0;reply<2;reply++) {
  atomic_store(&good.pipeline_failed,false);lost=0;end_result=-1;
  dec.command_flags=reply ? VK_COMMAND_GENERATE_REPLY_BIT_EXT : 0;
  vkr_dispatch_vkEndCommandBuffer(&dispatch,&e);
  assert(e.ret==-1 && lost==!reply && atomic_load(&good.pipeline_failed)==!reply);
 }
 dec.command_flags=0;
 int result=99;
 assert(vkr_pipeline_failure_result(&dispatch,&bad,&result) && result==VK_SUCCESS);
 dec.command_flags=VK_COMMAND_GENERATE_REPLY_BIT_EXT;
 assert(vkr_pipeline_failure_result(&dispatch,&bad,&result) && result==VK_ERROR_DEVICE_LOST);
 atomic_store(&good.pipeline_failed,false);result=99;
 assert(!vkr_pipeline_failure_result(&dispatch,&good,&result) && result==99);
 return 0;
}
'''
            source_path = directory / "test.c"
            source_path.write_text(code)
            binary = directory / "test"
            subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", str(source_path), "-o", str(binary)], check=True)
            result = subprocess.run([str(binary)], capture_output=True, text=True, check=True)
            self.assertIn("PORTWYN_VKR_INVALID_PIPELINE:context=17", result.stderr)

    @unittest.skipUnless(have_venus_host(), "needs cc and the pinned virglrenderer checkout")
    def test_actual_array_helper_and_decoder(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            tree = ast.parse(venus_host_file("src/venus/vkr_device_object.py"))
            template = next(ast.literal_eval(node.value) for node in tree.body if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "PIPELINE_OBJECT_ADD_ARRAY_TEMPL" for t in node.targets))
            helper = template.format(create_func_name="pipeline", vkr_type="pipeline", vk_type="VkPipeline", create_objs="pPipelines")
            lookup = "".join(function(venus_host_file("src/venus/vkr_cs.h"), name) for name in (
                "vkr_cs_decoder_unlock_object", "vkr_cs_decoder_lookup_object"))
            table = venus_host_file("src/venus/vkr_object_table.h").replace('#include "vkr_common.h"', "")
            code = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <inttypes.h>
#define VK_NULL_HANDLE 0
#define VK_OBJECT_TYPE_PIPELINE 19
#define likely(x) (x)
#define unlikely(x) (x)
#define vkr_log(...) ((void)0)
typedef uint64_t VkPipeline;
typedef uint64_t vkr_object_id;
typedef int VkObjectType;
struct list_head { int unused; };
struct vkr_object { uint64_t id; int type; union { VkPipeline pipeline; } handle; struct list_head track_head; };
struct vkr_pipeline { struct vkr_object base; };
''' + table + r'''
struct vkr_context { struct vkr_object_table table; };
struct vkr_device { int unused; };
struct object_array { unsigned count; void **objects; void *handle_storage; bool objects_stolen; };
struct vkr_cs_decoder { struct vkr_object_table *object_table; int *object_mutex; bool *fatal_error; uint32_t command_type; bool objects_locked, trace_lookups; uint64_t lookup_count; };
static int removed;
static void mtx_lock(int *m) { (void)m; }
static void mtx_unlock(int *m) { (void)m; }
static void list_del(struct list_head *head) { (void)head;removed++; }
static void vkr_cs_decoder_set_fatal(const struct vkr_cs_decoder *dec) { *dec->fatal_error=true; }
static void object_array_fini(struct object_array *arr) { assert(arr->objects_stolen); }
static void vkr_device_add_object(struct vkr_context *ctx,struct vkr_device *dev,struct vkr_object *obj) { (void)dev;assert(vkr_object_table_add(&ctx->table,obj)); }
''' + helper + lookup + r'''
static void create(struct vkr_context *ctx,bool async,uint64_t handle) {
 struct vkr_pipeline *obj=calloc(1,sizeof(*obj));obj->base.id=21295;obj->base.type=19;
 void *objects[]={obj};VkPipeline handles[]={handle},out[]={21295};
 struct object_array arr={1,objects,handles,false};struct vkr_device dev={0};
 vkr_pipeline_add_array(ctx,&dev,&arr,out,async);
 assert(out[0]==(handle ? 21295 : 0));
}
int main(void) {
 struct vkr_context ctx;assert(vkr_object_table_init(&ctx.table));int mutex=0;bool fatal=false;
 struct vkr_cs_decoder dec={.object_table=&ctx.table,.object_mutex=&mutex,.fatal_error=&fatal,.command_type=61};
 assert(!vkr_cs_decoder_lookup_object(&dec,0,19));assert(!fatal);
 create(&ctx,true,0);
 assert(!vkr_cs_decoder_lookup_object(&dec,21295,19));assert(fatal);assert(ctx.table.count==1);
 fatal=false;dec.command_type=93;
 assert(vkr_cs_decoder_lookup_object(&dec,21295,19)==vkr_object_table_search(&ctx.table,21295));assert(!fatal);
 dec.command_type=67;
 assert(!vkr_cs_decoder_lookup_object(&dec,21295,18));assert(fatal);assert(ctx.table.count==1);
 fatal=false;
 assert(!vkr_cs_decoder_lookup_object(&dec,21295,19));assert(!fatal);assert(!ctx.table.count);assert(removed==1);
 assert(!vkr_cs_decoder_lookup_object(&dec,999,19));assert(fatal);
 fatal=false;create(&ctx,false,0);assert(!ctx.table.count);
 create(&ctx,false,101);assert(vkr_cs_decoder_lookup_object(&dec,21295,19)==vkr_object_table_search(&ctx.table,21295));assert(!fatal);
 vkr_object_table_fini(&ctx.table);return 0;
}
'''
            path = directory / "test.c"; path.write_text(code)
            binary = directory / "test"
            subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", str(path), "-o", str(binary)], check=True)
            subprocess.run([str(binary)], check=True)

    def test_pipeline_routing_uses_thread_ring_after_command_recording(self):
        from tools.tests.graphics.test_venus_pipeline_errors import source
        text = source(ROOT / "build/upstream/mesa-guest-stable-20261009", "src/virtio/vulkan/vn_pipeline.c", "patches/mesa/0013-venus-pipeline-creation-errors.patch")
        body = function(text, "vn_get_target_ring")
        code = r'''
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
struct vn_ring { int id; };
struct vn_device { void *instance; struct vn_ring *primary_ring; };
static struct vn_ring secondary={2};static bool no_multi_ring;static int waits;
static struct vn_ring *vn_tls_get_ring(void *instance) { return no_multi_ring ? instance : &secondary; }
static bool vn_tls_get_async_pipeline_create(void) { return true; }
static void vn_ring_wait_all(struct vn_ring *ring) { assert(ring->id==1);waits++; }
''' + body + r'''
int main(void) {
 struct vn_ring primary={1};struct vn_device dev={&primary,&primary};
 assert(vn_get_target_ring(&dev)==&secondary);assert(waits==1);
 no_multi_ring=true;assert(vn_get_target_ring(&dev)==&primary);assert(waits==1);
 return 0;
}
'''
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "routing.c"; path.write_text(code)
            binary = Path(directory) / "routing"
            subprocess.run(["cc", "-Wno-unused-function", str(path), "-o", str(binary)], check=True)
            subprocess.run([str(binary)], check=True)


if __name__ == "__main__":
    unittest.main()
