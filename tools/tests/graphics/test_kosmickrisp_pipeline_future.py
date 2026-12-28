"""The driver's background compile queue, as the build has it."""
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from kk_patched_files import patched_files

ROOT = Path(__file__).resolve().parents[3]
PROBE = "tools/tests/probes/kosmickrisp/kk_pipeline_future.c"
HEADER = "src/kosmickrisp/vulkan/kk_pipeline_future.h"


@unittest.skipUnless(platform.system() == "Darwin", "uses macOS thread priorities")
class PipelineFutureTests(unittest.TestCase):
    def test_queue(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            patched_files({HEADER: "tools/kk_pipeline_future.h"}, tree / "mesa")
            probe = tree / PROBE
            probe.parent.mkdir(parents=True)
            shutil.copyfile(ROOT / PROBE, probe)
            shutil.copyfile(tree / "mesa" / HEADER, tree / "tools/kk_pipeline_future.h")
            subprocess.run(["cc", "-Wall", "-Wextra", "-Werror", "-Wno-unused-function",
                            str(probe), "-o", str(tree / "probe")], check=True)
            # Without an argument it runs every mode in its own process.
            done = subprocess.run([str(tree / "probe")], capture_output=True, text=True, timeout=120)
            self.assertEqual((done.returncode, done.stderr), (0, ""))
            self.assertIn("pipeline future controls: parallel", done.stdout)


if __name__ == "__main__":
    unittest.main()
