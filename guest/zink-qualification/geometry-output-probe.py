#!/usr/bin/env python3
"""Draw quads from a geometry shader and compare every pixel with the expected one."""

from __future__ import annotations

import ctypes as c
import importlib.util
import itertools
import json
from pathlib import Path
import sys

SPEC = importlib.util.spec_from_file_location(
    "glx_capability_probe", Path(__file__).with_name("glx-capability-probe.py"))
GLX = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GLX)

SIZE, CELL, HALF, BLUE = 128, 32, 12.8, 64
CELLS = (SIZE // CELL) ** 2
CONVENTIONS = {"first": 0x8E4D, "last": 0x8E4E}
WRITES = ("loop", "uniform-loop", "unrolled")
INPUTS = {"points": (0x0000, 1), "triangles": (0x0004, 3)}  # GL_POINTS, GL_TRIANGLES

VERTEX = """#version 450
void main() {
    int cell = gl_VertexID / %d, corner = gl_VertexID %% %d;
    vec2 offset = vec2(corner == 1, corner == 2) * 0.1;
    gl_Position = vec4((vec2(cell %% 4, cell / 4) * 2.0 + 1.0) / 4.0 - 1.0 + offset, 0, 1);
}"""
GEOMETRY = """#version 450
layout(%s) in;
layout(triangle_strip, max_vertices = 4) out;
uniform int count;
uniform float blue;
%s out vec4 color;
void corner(int k) {
    vec2 side = vec2(k & 1, k >> 1) * 2.0 - 1.0;
    gl_Position = vec4(gl_in[0].gl_Position.xy + side * 0.2, 0, 1);
    color = vec4(k == 3 ? 1.0 : 0.0, k == 3 ? 0.0 : 1.0, blue, 1);
    EmitVertex();
}
void main() {
    %s
    EndPrimitive();
}"""
FRAGMENT = """#version 450
%s in vec4 color;
out vec4 result;
void main() { result = color; }"""
BODIES = {
    "loop": "for (int k = 0; k < 4; k++) corner(k);",
    "uniform-loop": "for (int k = 0; k < count; k++) corner(k);",
    "unrolled": "corner(0); corner(1); corner(2); corner(3);",
}


def expected(qualifier: str, convention: str, x: int, y: int) -> tuple[int, int, int, int] | None:
    """The colour of a pixel, or None on an edge, where either side is right."""
    u, v = ((p % CELL + 0.5 - CELL / 2 + HALF) / (2 * HALF) for p in (x, y))
    pixel = 1 / (2 * HALF)
    if min(u, v) < -pixel or max(u, v) > 1 + pixel:
        return 0, 0, 0, 255
    if min(u, v) < pixel or max(u, v) > 1 - pixel or abs(u + v - 1) < 2 * pixel:
        return None
    # Only the strip's last corner is red. It is the last vertex of the upper triangle.
    red = max(0.0, u + v - 1)
    if qualifier == "flat":
        red = float(convention == "last" and u + v > 1)
    return round(red * 255), round((1 - red) * 255), BLUE, 255


def wrong_pixels(pixels, qualifier: str, convention: str) -> list[tuple]:
    wrong = []
    for y, x in itertools.product(range(SIZE), repeat=2):
        want = expected(qualifier, convention, x, y)
        got = tuple(pixels[(y * SIZE + x) * 4:(y * SIZE + x) * 4 + 4])
        if want and any(abs(a - b) > 3 for a, b in zip(want, got)):
            wrong.append((x, y, want, got))
    return wrong


def program(gl, sources: dict[int, str]) -> int:
    result = gl.glCreateProgram()
    status, log = c.c_int(), c.create_string_buffer(4096)
    for kind, source in sources.items():
        shader = gl.glCreateShader(kind)
        text = c.c_char_p(source.encode())
        gl.glShaderSource(shader, 1, c.byref(text), None)
        gl.glCompileShader(shader)
        gl.glGetShaderiv(shader, 0x8B81, c.byref(status))  # GL_COMPILE_STATUS
        if not status.value:
            gl.glGetShaderInfoLog(shader, len(log), None, log)
            raise RuntimeError(log.value.decode(errors="replace"))
        gl.glAttachShader(result, shader)
    gl.glLinkProgram(result)
    gl.glGetProgramiv(result, 0x8B82, c.byref(status))  # GL_LINK_STATUS
    if not status.value:
        gl.glGetProgramInfoLog(result, len(log), None, log)
        raise RuntimeError(log.value.decode(errors="replace"))
    return result


def check(gl) -> dict[str, object]:
    gl.glShaderSource.argtypes = [c.c_uint, c.c_int, c.POINTER(c.c_char_p), c.c_void_p]
    gl.glClearColor.argtypes = [c.c_float] * 4
    gl.glUniform1f.argtypes = [c.c_int, c.c_float]
    gl.glReadPixels.argtypes = [c.c_int] * 4 + [c.c_uint] * 2 + [c.c_void_p]
    texture, framebuffer, array = c.c_uint(), c.c_uint(), c.c_uint()
    gl.glGenTextures(1, c.byref(texture))
    gl.glBindTexture(0x0DE1, texture)  # GL_TEXTURE_2D
    gl.glTexStorage2D(0x0DE1, 1, 0x8058, SIZE, SIZE)  # GL_RGBA8
    gl.glGenFramebuffers(1, c.byref(framebuffer))
    gl.glBindFramebuffer(0x8D40, framebuffer)
    gl.glFramebufferTexture2D(0x8D40, 0x8CE0, 0x0DE1, texture, 0)
    if gl.glCheckFramebufferStatus(0x8D40) != 0x8CD5:
        raise RuntimeError("incomplete framebuffer")
    gl.glGenVertexArrays(1, c.byref(array))
    gl.glBindVertexArray(array)
    gl.glViewport(0, 0, SIZE, SIZE)
    gl.glClearColor(0, 0, 0, 1)
    pixels = (c.c_ubyte * (SIZE * SIZE * 4))()
    cases = {}
    for qualifier, write, source in itertools.product(("smooth", "flat"), WRITES, INPUTS):
        mode, vertices = INPUTS[source]
        name = program(gl, {
            0x8B31: VERTEX % (vertices, vertices),
            0x8DD9: GEOMETRY % (source, qualifier, BODIES[write]),
            0x8B30: FRAGMENT % qualifier,
        })
        gl.glUseProgram(name)
        gl.glUniform1f(gl.glGetUniformLocation(name, b"blue"), BLUE / 255)
        gl.glUniform1i(gl.glGetUniformLocation(name, b"count"), 4)
        for convention, token in CONVENTIONS.items():
            gl.glProvokingVertex(token)
            gl.glClear(GLX.GL_COLOR_BUFFER_BIT)
            gl.glDrawArrays(mode, 0, CELLS * vertices)
            c.memset(pixels, 0x55, len(pixels))
            gl.glReadPixels(0, 0, SIZE, SIZE, GLX.GL_RGBA, GLX.GL_UNSIGNED_BYTE, pixels)
            wrong = wrong_pixels(pixels, qualifier, convention)
            errors = GLX.drain_errors(gl)
            cases[f"{qualifier} {convention} {write} {source}"] = {
                "passed": not wrong and not errors, "wrong_pixels": len(wrong),
                "first_wrong": wrong[:1], "gl_errors": errors}
    return cases


def core_context(probe, share=None):
    attributes = (c.c_int * 7)(
        GLX.GLX_CONTEXT_MAJOR_VERSION_ARB, 4, GLX.GLX_CONTEXT_MINOR_VERSION_ARB, 5,
        GLX.GLX_CONTEXT_PROFILE_MASK_ARB, GLX.GLX_CONTEXT_CORE_PROFILE_BIT_ARB, 0)
    context = probe.create_context(probe.display, probe.config, share, True, attributes)
    if not context or not probe.gl.glXMakeCurrent(probe.display, probe.window, context):
        raise RuntimeError("no OpenGL 4.5 core context")
    return context


def main() -> int:
    probe = GLX.Probe()
    core_context(probe)
    cases = check(probe.gl)
    failed = [name for name, case in cases.items() if not case["passed"]]
    print(json.dumps({"renderer": GLX.gl_string(probe.gl, GLX.GL_RENDERER),
                      "version": GLX.gl_string(probe.gl, GLX.GL_VERSION),
                      "libraries": GLX.loaded_graphics_maps(),
                      "failed": failed, "cases": cases}, indent=1))
    return bool(failed)


if __name__ == "__main__":
    sys.exit(main())
