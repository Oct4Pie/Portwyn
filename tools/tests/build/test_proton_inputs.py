import re
import subprocess
import tempfile
import unittest
from pathlib import Path

BUILDER = Path(__file__).resolve().parents[3] / 'scripts/build-proton-guest'


class ProtonInputsTests(unittest.TestCase):
    """A changed patch must not reuse an old build folder."""

    def setUp(self):
        self.text = BUILDER.read_text()
        self.names = sorted(set(re.findall(r'^\s*(\w+_patch(?:es)?_sha256)=', self.text, re.M)))
        block = self.text[self.text.index("    # Every patch hash set above"):]
        self.block = block[:block.index('} >"$expected_inputs"')]

    def record(self, values):
        script = ''.join(f'{name}={value}\n' for name, value in values.items()) + self.block
        with tempfile.NamedTemporaryFile('w', suffix='.sh') as file:
            file.write(script)
            file.flush()
            return subprocess.run(['sh', '-eu', file.name], capture_output=True, text=True, check=True).stdout

    def test_every_patch_hash_is_recorded(self):
        self.assertGreater(len(self.names), 30)
        values = {name: format(number, '064x') for number, name in enumerate(self.names)}
        self.assertEqual(self.record(values).splitlines(),
                         sorted(f'{name}={value}' for name, value in values.items()))

    def test_every_applied_patch_has_a_hash(self):
        applied = set(re.findall(r'apply (?:--check )?"\$(\w+_patch)"', self.text))
        self.assertEqual(sorted(name for name in applied if name + '_sha256' not in self.names), [])


if __name__ == '__main__':
    unittest.main()
