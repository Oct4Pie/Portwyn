"""The compiled-copy runner behaves like running the helper directly."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
import shutil
import subprocess
import tempfile
import unittest

from tools.build import compile_guest_helpers

ROOT = Path(__file__).resolve().parents[3]
RUNNER = ROOT / 'guest/runtime/portwyn-py'


class CompiledHelpers(unittest.TestCase):
    def stage(self, root):
        for name in (*compile_guest_helpers.DIRECTORIES, 'opt/portwyn/proton'):
            (root / name).mkdir(parents=True)
        (root / 'opt/portwyn/proton/proton').write_text('pass\n')
        bin = root / 'usr/local/bin'
        shutil.copy(RUNNER, bin / 'portwyn-py')
        (bin / 'helper').write_text(
            '#!/usr/bin/python3 -I\nimport runpy, sys\nfrom pathlib import Path\n'
            'other = runpy.run_path(str(Path(__file__).with_name("other")))\n'
            'def main():\n    print(__name__, Path(__file__).name, sys.argv[1:], other["name"](), other["__name__"])\n'
            'if __name__ == "__main__":\n    main()\n    sys.exit(7)\n')
        (bin / 'other').write_text('#!/usr/bin/python3 -I\nword = "one"\ndef name():\n    return word\n')
        (bin / 'script').write_text('#!/bin/sh\n')
        return bin

    def run_helper(self, *command):
        result = subprocess.run([sys.executable, '-I', *map(str, command), 'a', 'b c'], capture_output=True, text=True,
                                env=dict(PATH=os.environ['PATH']))
        self.assertEqual((result.returncode, result.stderr), (7, ''))
        return result.stdout

    def test_same_result_with_without_and_after_a_stale_compiled_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin = self.stage(root)
            direct = self.run_helper(bin / 'helper')
            self.assertEqual(direct, "__main__ helper ['a', 'b c'] one <run_path>\n")
            self.assertEqual(self.run_helper(bin / 'portwyn-py', bin / 'helper'), direct)
            self.assertFalse((bin / '__pycache__').exists())
            compiled = compile_guest_helpers.compile_helpers(root)
            self.assertEqual({path.name for path in compiled}, {'portwyn-py', 'helper', 'other', 'proton'})
            self.assertEqual(self.run_helper(bin / 'portwyn-py', bin / 'helper'), direct)
            # Same size and time: only the recorded hash can tell.
            before = (bin / 'other').stat()
            (bin / 'other').write_text((bin / 'other').read_text().replace('one', 'two'))
            os.utime(bin / 'other', ns=(before.st_atime_ns, before.st_mtime_ns))
            self.assertEqual(self.run_helper(bin / 'portwyn-py', bin / 'helper'), direct.replace('one', 'two'))


if __name__ == '__main__':
    unittest.main()
