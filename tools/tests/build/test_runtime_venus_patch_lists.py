"""The runtime builder repeats the guest Venus patch set in two places.

`scripts/build/guest/build-venus-guest` applies the patches; `scripts/build-runtime-guest`
checks a reused Venus build against its own list and writes another list into
the seed's provenance manifest, which the package step compares with the
builder. A patch added to the builder but not to both runtime lists fails the
package step only after a full runtime build.
"""
from pathlib import Path
import os
import re
import subprocess
import unittest

from tools.lib import patch_manifest

ROOT = Path(__file__).resolve().parents[3]
BUILDER = ROOT / 'scripts/build/guest/build-venus-guest'
EXPERIMENTS = {
    '0038-venus-internal-present-marker.patch': 'PORTWYN_VENUS_INTERNAL_MARKER',
    '0039-venus-short-ring-idle.patch': 'PORTWYN_VENUS_SHORT_RING_IDLE',
}


def builder_venus_patches() -> set[str]:
    text = patch_manifest.expand(BUILDER)
    return {Path(name).name for name in re.findall(r'patches/mesa/[\w.-]+\.patch', text)} - EXPERIMENTS.keys()


def runtime_text() -> str:
    return (ROOT / 'scripts/build-runtime-guest').read_text().replace('\\\n', ' ')


class RuntimeVenusPatchLists(unittest.TestCase):
    # Mutually exclusive by Mesa pin; the builder carries both.
    PIN_SPECIFIC = {'0010-upstream-venus-tls-unload.patch'}

    def test_experiments_require_separate_output(self):
        # Zero jobs prevents a build even if the output guard regresses.
        for filename, option in EXPERIMENTS.items():
            with self.subTest(option=option):
                self.assertIn(filename, patch_manifest.expand(BUILDER))
                self.assertNotIn(filename, runtime_text())
                result = subprocess.run(
                    ['sh', str(BUILDER)], capture_output=True, text=True,
                    env={'PATH': os.environ['PATH'], 'PORTWYN_VENUS_VARIANT': 'mesa-26.2-stable',
                         option: '1', 'PORTWYN_BUILD_JOBS': '0'},
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn('requires PORTWYN_VENUS_EXPERIMENTAL_BUILD_ROOT', result.stderr)

    def test_manifest_lists_every_venus_patch(self):
        self.assertIn('0003-venus-26.2.3-disable-unreliable-x11-present-wait.patch',
                      builder_venus_patches())
        recorded = set()
        for args in re.findall(r'write_component_patches venus\s+([^\n]+)', runtime_text()):
            recorded |= {Path(p).name for p in re.findall(r'patches/mesa/[\w.-]+\.patch', args)}
        missing = builder_venus_patches() - recorded
        self.assertFalse(missing, f'add to write_component_patches venus: {sorted(missing)}')

    def test_reuse_check_lists_every_venus_patch(self):
        text = runtime_text()
        reused = set()
        for value in re.findall(r'venus_reuse_patches=["\']([^"\']+)["\']', text):
            reused |= {name for name in value.split() if name.endswith('.patch')}
        missing = builder_venus_patches() - reused - self.PIN_SPECIFIC
        self.assertFalse(missing, f'add to venus_reuse_patches: {sorted(missing)}')


if __name__ == '__main__':
    unittest.main()
