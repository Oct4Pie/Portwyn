#!/usr/bin/env python3
"""Wait for a busy GPU with the longest timeouts glClientWaitSync takes."""

from __future__ import annotations

import ctypes as c
import importlib.util
import itertools
import json
from pathlib import Path
import sys
import time

SPEC = importlib.util.spec_from_file_location(
    "geometry_output_probe", Path(__file__).with_name("geometry-output-probe.py"))
SHARED = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SHARED)
GLX = SHARED.GLX

SIZE = 1024
ALREADY_SIGNALED, TIMEOUT_EXPIRED, CONDITION_SATISFIED = 0x911A, 0x911B, 0x911C
# WineD3D waits for INT64_MAX.
TIMEOUTS = {"none": 0, "int64-max": 2 ** 63 - 1, "uint64-max": 2 ** 64 - 1}
VERTEX = """#version 450
void main() { gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0, 0, 1); }"""
FRAGMENT = """#version 450
out vec4 result;
void main() {
    vec2 z = gl_FragCoord.xy / 1024.0;
    for (int i = 0; i < %d; i++) z = fract(sin(z.yx * 91.7) * %.9f);
    result = vec4(z, 0, 1);
}"""


def check(gl, use=lambda context: None, rounds: int = 20, steps: int = 400) -> dict[str, dict[str, object]]:
    """`use` makes the first or the second of two sharing contexts current."""
    gl.glShaderSource.argtypes = [c.c_uint, c.c_int, c.POINTER(c.c_char_p), c.c_void_p]
    gl.glFenceSync.argtypes, gl.glFenceSync.restype = [c.c_uint, c.c_uint], c.c_void_p
    gl.glClientWaitSync.argtypes, gl.glClientWaitSync.restype = [c.c_void_p, c.c_uint, c.c_uint64], c.c_uint
    gl.glDeleteSync.argtypes = [c.c_void_p]
    texture, framebuffer, array = c.c_uint(), c.c_uint(), c.c_uint()
    use(0)
    gl.glGenTextures(1, c.byref(texture))
    gl.glBindTexture(0x0DE1, texture)  # GL_TEXTURE_2D
    gl.glTexStorage2D(0x0DE1, 1, 0x8058, SIZE, SIZE)  # GL_RGBA8
    gl.glGenFramebuffers(1, c.byref(framebuffer))
    gl.glBindFramebuffer(0x8D40, framebuffer)
    gl.glFramebufferTexture2D(0x8D40, 0x8CE0, 0x0DE1, texture, 0)
    gl.glGenVertexArrays(1, c.byref(array))
    gl.glBindVertexArray(array)
    gl.glViewport(0, 0, SIZE, SIZE)
    results = {}
    seed = 43 + time.time() % 1000 / 1000
    for waiter, (label, timeout) in itertools.product((0, 1), TIMEOUTS.items()):
        answers, milliseconds = [], []
        for _ in range(rounds):
            # A new shader each time keeps the flush in the driver's queue while it compiles.
            seed += 1e-6
            name = SHARED.program(gl, {0x8B31: VERTEX, 0x8B30: FRAGMENT % (steps, seed)})
            gl.glUseProgram(name)
            gl.glDrawArrays(0x0004, 0, 3)
            fence = gl.glFenceSync(0x9117, 0)  # GL_SYNC_GPU_COMMANDS_COMPLETE
            if waiter:
                gl.glFlush()
                use(1)
            start = time.perf_counter()
            answers.append(gl.glClientWaitSync(fence, 0 if waiter else 1, timeout))  # GL_SYNC_FLUSH_COMMANDS_BIT
            milliseconds.append((time.perf_counter() - start) * 1000)
            if waiter:
                use(0)
            gl.glFinish()
            gl.glDeleteSync(fence)
            gl.glUseProgram(0)
            gl.glDeleteProgram(name)
        results[f"{'other' if waiter else 'same'}-context {label}"] = {
            "answers": {hex(a): answers.count(a) for a in sorted(set(answers))},
            "median_ms": round(sorted(milliseconds)[rounds // 2], 2)}
    results["gl_errors"] = GLX.drain_errors(gl)
    return results


def verdict(results: dict) -> str:
    done = {hex(ALREADY_SIGNALED), hex(CONDITION_SATISFIED)}
    waits = {name: set(result["answers"]) for name, result in results.items() if name != "gl_errors"}
    if results["gl_errors"] or any(answers - done for name, answers in waits.items() if not name.endswith(" none")):
        return "failed"
    # Without unfinished work the long waits prove nothing.
    busy = all(hex(TIMEOUT_EXPIRED) in answers for name, answers in waits.items() if name.endswith(" none"))
    return "passed" if busy else "gpu was never busy"


def main() -> int:
    probe = GLX.Probe()
    first = SHARED.core_context(probe)
    contexts = first, SHARED.core_context(probe, share=first)

    def use(index: int) -> None:
        if not probe.gl.glXMakeCurrent(probe.display, probe.window, contexts[index]):
            raise RuntimeError("cannot switch contexts")

    results = check(probe.gl, use)
    result = verdict(results)
    print(json.dumps({"renderer": GLX.gl_string(probe.gl, GLX.GL_RENDERER),
                      "version": GLX.gl_string(probe.gl, GLX.GL_VERSION),
                      "libraries": GLX.loaded_graphics_maps(), "result": result, **results}, indent=1))
    return {"passed": 0, "failed": 1}.get(result, 2)


if __name__ == "__main__":
    sys.exit(main())
