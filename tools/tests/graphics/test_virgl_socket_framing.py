"""Compile the pinned virglrenderer socket receive code against malformed records.

Runs tools/tests/probes/transport/virgl_socket_framing.c on the two socket files
of the shipped renderer. With BEFORE=1 the same fixture shows upstream's
overflow, short reply and fd leak, which patch 0040 fixes. The Darwin branch is
selected through a stub header on Linux; on macOS
scripts/check/check-virgl-proxy-liveness runs the fixture with real build flags.
"""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.tests.graphics.patched_sources import have_venus_host, venus_host_file

TARGETS = {
    "PROXY": ("src/proxy/proxy_socket.c", ["src/proxy/proxy_socket.h", "src/proxy/server/render_protocol.h"], "src"),
    "SERVER": ("server/render_socket.c", ["server/render_socket.h"], "server"),
}


@unittest.skipUnless(have_venus_host(), "needs cc and the pinned virglrenderer checkout")
class SocketFraming(unittest.TestCase):
    def build_and_run(self, target):
        source, stubs, include = TARGETS[target]
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            path = work / source
            path.parent.mkdir(parents=True)
            path.write_text(venus_host_file(source))
            for stub in stubs:
                (work / stub).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(Path(__file__).parents[1] / "probes/transport/virgl_socket_framing_stub.h", work / stub)
            binary = work / "framing"
            subprocess.run(["cc", "-std=gnu11", "-D_GNU_SOURCE", "-DFRAMING_TARGET_" + target,
                            "-Wall", "-Wno-unused-function", "-I", str(work / include),
                            str(path), str(Path(__file__).parents[1] / "probes/transport/virgl_socket_framing.c"),
                            "-o", str(binary)], check=True)
            return subprocess.run([str(binary)], capture_output=True, text=True, timeout=20)

    def test_proxy_rejects_oversized_short_and_cleans_fds(self):
        result = self.build_and_run("PROXY")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_server_rejects_oversized_and_cleans_fds(self):
        result = self.build_and_run("SERVER")
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
