import platform
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
PATCH = ROOT / 'patches/proton-exp11/0046-wine-arm64-string-functions.patch'
HEADER = '+++ b/include/wine/arm64_string.h\n'


@unittest.skipUnless(platform.machine() in ('arm64', 'aarch64'), 'needs an ARM64 host')
class WineArm64StringsTest(unittest.TestCase):
    def test_functions_match_byte_loops(self):
        body = PATCH.read_text().split(HEADER, 1)[1].split('\ndiff --git', 1)[0]
        source = '\n'.join(line[1:] for line in body.splitlines()[1:] if line.startswith('+'))
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, 'arm64_string.h').write_text(source + '\n')
            program = Path(directory, 'check')
            subprocess.run(['cc', '-O2', '-Wall', '-Werror', '-fno-builtin', '-I', directory,
                            '-o', program, ROOT / 'tools/tests/probes/wine/arm64_string_check.c'],
                           check=True)
            result = subprocess.run([program], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout)


if __name__ == '__main__':
    unittest.main()
