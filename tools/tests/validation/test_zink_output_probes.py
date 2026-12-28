"""The geometry and fence probes must reject wrong pixels and early timeouts."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import importlib.util
import unittest
from unittest.mock import Mock

FOLDER = Path(__file__).resolve().parents[3] / "guest/zink-qualification"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), FOLDER / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


GEOMETRY = load("geometry-output-probe")
FENCE = load("fence-wait-probe")


def image(qualifier, convention):
    pixels = bytearray()
    for y in range(GEOMETRY.SIZE):
        for x in range(GEOMETRY.SIZE):
            pixels += bytes(GEOMETRY.expected(qualifier, convention, x, y) or (1, 2, 3, 4))
    return pixels


class FakeGL(Mock):
    """Draws what `picture` returns for the program and convention in use."""

    def start(self, picture):
        self.glCheckFramebufferStatus.return_value = 0x8CD5
        self.glGetError.return_value = 0
        ok = lambda name, what, pointer: setattr(pointer._obj, "value", 1)
        self.glGetShaderiv.side_effect = self.glGetProgramiv.side_effect = ok
        sources = []
        self.glShaderSource.side_effect = lambda shader, count, text, length: sources.append(text._obj.value.decode())

        def read(x, y, width, height, format_, type_, pixels):
            qualifier = "flat" if "flat in" in sources[-1] else "smooth"
            token = self.glProvokingVertex.call_args.args[0]
            convention = {v: k for k, v in GEOMETRY.CONVENTIONS.items()}[token]
            pixels[:] = picture(qualifier, convention)
        self.glReadPixels.side_effect = read
        return self


class GeometryOutputTests(unittest.TestCase):
    def test_known_pixels(self):
        # Below the diagonal, near the red corner, and between two quads.
        self.assertEqual(GEOMETRY.expected("smooth", "last", 7, 7), (0, 255, 64, 255))
        self.assertEqual(GEOMETRY.expected("smooth", "last", 25, 25), (189, 66, 64, 255))
        self.assertEqual(GEOMETRY.expected("flat", "last", 25, 25), (255, 0, 64, 255))
        self.assertEqual(GEOMETRY.expected("flat", "first", 25, 25), (0, 255, 64, 255))
        self.assertEqual(GEOMETRY.expected("smooth", "last", 32, 32), (0, 0, 0, 255))
        self.assertIsNone(GEOMETRY.expected("smooth", "last", 16, 16))

    def test_every_case_passes_with_the_right_image(self):
        cases = GEOMETRY.check(FakeGL().start(image))
        self.assertEqual(len(cases), 24)
        self.assertTrue(all(case["passed"] for case in cases.values()))

    def test_smooth_drawn_as_flat_fails(self):
        cases = GEOMETRY.check(FakeGL().start(lambda qualifier, convention: image("flat", convention)))
        self.assertEqual({name.split()[0] for name, case in cases.items() if not case["passed"]}, {"smooth"})
        self.assertEqual(sum(not case["passed"] for case in cases.values()), 12)

    def test_the_other_convention_fails(self):
        swap = {"first": "last", "last": "first"}
        cases = GEOMETRY.check(FakeGL().start(lambda qualifier, convention: image(qualifier, swap[convention])))
        self.assertEqual({name.split()[0] for name, case in cases.items() if not case["passed"]}, {"flat"})

    def test_one_wrong_pixel_and_nothing_drawn_fail(self):
        pixels = image("smooth", "last")
        pixels[(100 * GEOMETRY.SIZE + 120) * 4] += 20
        self.assertEqual([w[:2] for w in GEOMETRY.wrong_pixels(pixels, "smooth", "last")], [(120, 100)])
        self.assertTrue(GEOMETRY.wrong_pixels(bytes((0, 0, 0, 255)) * GEOMETRY.SIZE ** 2, "smooth", "last"))


class FenceWaitTests(unittest.TestCase):
    def results(self, answer):
        gl = Mock()
        gl.glGetError.return_value = 0
        gl.glGetShaderiv.side_effect = gl.glGetProgramiv.side_effect = (
            lambda name, what, pointer: setattr(pointer._obj, "value", 1))
        gl.glClientWaitSync.side_effect = lambda fence, flags, timeout: answer(timeout)
        self.used = []
        return FENCE.check(gl, self.used.append, rounds=3)

    def test_an_early_timeout_fails(self):
        good = self.results(lambda t: 0x911C if t else 0x911B)
        self.assertEqual(FENCE.verdict(good), "passed")
        self.assertEqual(self.used, [0] + [1, 0] * 9)
        # Mesa 26.2 before the fix.
        self.assertEqual(FENCE.verdict(self.results(lambda t: 0x911C if t == 2 ** 64 - 1 else 0x911B)), "failed")
        good["other-context int64-max"]["answers"] = {"0x911b": 1, "0x911c": 2}
        self.assertEqual(FENCE.verdict(good), "failed")
        self.assertEqual(FENCE.verdict(self.results(lambda t: 0x911D if t else 0x911B)), "failed")

    def test_an_idle_gpu_is_no_pass(self):
        self.assertEqual(FENCE.verdict(self.results(lambda t: 0x911A)), "gpu was never busy")


if __name__ == "__main__":
    unittest.main()
