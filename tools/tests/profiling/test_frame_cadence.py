"""Exercise the developer interpolation schedule without a display or Metal."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


@unittest.skipUnless(shutil.which("cc"), "requires a C compiler")
class FrameCadenceTests(unittest.TestCase):
    def test_rates_stalls_and_screen_changes(self):
        source = Path(__file__).with_name("frame_cadence.c")
        with tempfile.TemporaryDirectory() as directory:
            probe = Path(directory) / "cadence"
            subprocess.run(
                [
                    "cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                    "-I", str(source.parents[2] / "profiling"),
                    str(source), "-lm", "-o", str(probe),
                ],
                check=True,
            )
            subprocess.run([probe], check=True, stdout=subprocess.PIPE)
