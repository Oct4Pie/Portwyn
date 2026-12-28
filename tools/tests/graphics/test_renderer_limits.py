"""Send oversized requests to the built renderer's own code. Needs no VM."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SOURCE = Path(os.environ.get("PORTWYN_VENUS_HOST_SOURCE_DIR", ROOT / "build/upstream/virglrenderer"))
BUILD = SOURCE / "build-portwyn"
PROBES = ROOT / "tools/tests/probes/transport"


def built():
    return (sys.platform == "darwin" and (BUILD / "compile_commands.json").is_file()
            and (SOURCE / "src/venus/vkr_host_copy_size.h").is_file())


@unittest.skipUnless(built(), "needs scripts/build/host/build-venus-host with its current patches")
class RendererLimits(unittest.TestCase):
    def run_probe(self, name, like, *cases):
        """Compile a probe with the flags of a renderer source file."""
        entry = next(e for e in json.loads((BUILD / "compile_commands.json").read_text())
                     if e["file"].endswith(like))
        words = shlex.split(entry["command"])
        flags, skip = [], False
        for word in words[1:]:
            if skip or word in ("-c", "-MD", "-DNDEBUG") or word.endswith(like):
                skip = False
            elif word in ("-o", "-MQ", "-MF"):
                skip = True
            else:
                flags.append(word)
        libraries = [str(BUILD / "src" / path) for path in
                     ("libvirgl.a", "gallium/libgallium.a", "mesa/libmesa.a")]
        epoxy = subprocess.check_output(
            ["otool", "-l", str(BUILD / "src/libvirglrenderer.1.dylib")], text=True)
        epoxy = next(line.split()[1] for line in epoxy.splitlines()
                     if line.strip().startswith("path ") and "epoxy" in line)
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / name
            subprocess.run([words[0], *flags, "-w", "-I", str(SOURCE / "src/venus"), str(PROBES / f"{name}.c"),
                            *libraries, f"-L{epoxy}", "-lepoxy", f"-Wl,-rpath,{epoxy}",
                            *(word for name in ("IOSurface", "Foundation", "Metal", "OpenGL")
                              for word in ("-framework", name)), "-o", str(binary)],
                           cwd=entry["directory"], check=True, capture_output=True, text=True)
            return [subprocess.run([binary, *case], check=True, capture_output=True, text=True,
                                   timeout=30).stdout.split() for case in (cases or [()])]

    def test_host_copies_and_queries(self):
        [out] = self.run_probe("venus_copy_sizes", "/vkr_host_copy.c")
        self.assertEqual(out[-1], "passed")

    def test_blob_reply_types(self):
        [out] = self.run_probe("proxy_blob_types", "/proxy_context.c")
        self.assertEqual(out[-1], "passed")

    def test_neptune_updates(self):
        [out] = self.run_probe("neptune_update_sizes", "/npt_resource.c")
        self.assertEqual(out[-1], "passed")

    def test_neptune_failed_creates(self):
        [out] = self.run_probe("neptune_failed_creates", "/npt_context.c")
        self.assertEqual(out[-1], "passed")

    def test_shader_tables(self):
        cases = {("missing-inputs", "56"): ["1", "inputs=64"],
                 ("missing-inputs", "60"): ["0", "inputs=0"],
                 ("color-index", "20"): ["1"],
                 ("fragment-outputs", "40"): ["1", "samplers=0", "images=0"],
                 ("input-order", "0"): ["1"],
                 ("stream-output", "1"): ["1"],
                 ("stream-output", "9"): ["0"],
                 ("passthrough", "64"): ["1"],
                 ("passthrough", "70"): ["0"]}
        self.assertEqual(self.run_probe("vrend_shader_limits", "/vrend_shader.c", *cases),
                         list(cases.values()))

    def test_cgl_frame_layouts(self):
        source = Path(os.environ.get("PORTWYN_CGL_RENDERER_SOURCE_DIR", ROOT / "build/upstream/virglrenderer-cgl"))
        build = Path(os.environ.get("PORTWYN_CGL_RENDERER_BUILD_DIR", ROOT / "build/build/virgl-cgl"))
        code = source / "src/vrend/vrend_cgl.m"
        if not (build / "src").is_dir() or not code.is_file() or "fstat(" not in code.read_text():
            self.skipTest("needs scripts/build/host/build-virgl-cgl-host with patch 0007")
        include = [build / "src", *(source / "src" / path for path in
                   ("", "vrend", "virgl", "gallium/include", "mesa", "mesa/pipe"))]
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "layout"
            subprocess.run(["xcrun", "clang", "-w", *(f"-I{path}" for path in include),
                            str(PROBES / "cgl_import_layout.m"),
                            *(word for name in ("IOSurface", "Foundation", "Metal", "OpenGL")
                              for word in ("-framework", name)), "-o", str(binary)], check=True)
            subprocess.run([binary], check=True, timeout=30, capture_output=True)


if __name__ == "__main__":
    unittest.main()
