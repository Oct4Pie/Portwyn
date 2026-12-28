"""Exercise the runtime builder's frozen Neptune acceptance without building a VM."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
REVISION = "9af316b3d8690c6f8a3026e4e88bd8035362d0b1"


class FrozenNeptuneTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        for abi in ("arm64ec", "pe32"):
            (self.root / abi).mkdir()
        source = (ROOT / "scripts/build-runtime-guest").read_text()
        start = source.index('if test -n "$neptune_frozen"; then')
        stop = source.index('\nfex_runtime=', start)
        # Test recipe selection, not artifact hashing. Both digests and the
        # artifact inventory are controlled fixture data.
        self.block = """set -eu
shasum() {
    if test "${3:-}" = -c; then return "${FAKE_CHECK:-0}"; fi
    printf 'fixture-digest  fixture\\n'
}
python3() {
    case "$1" in */tools/lib/patch_identity.py) printf 'fixture-digest  fixture\\n' ;; *) command python3 "$@" ;; esac
}
""" + source[start:stop]

    def write_lock(self, abi, patches):
        text = f"virtio_win_mesa_revision={REVISION}\n"
        text += "".join(f"patch_{number:04}_sha256=fixture-digest\n" for number in patches)
        (self.root / abi / "build.lock").write_text(text)

    def accept(self, **variables):
        return subprocess.run(
            ["sh", "-c", self.block],
            env=dict(os.environ, project_dir=str(ROOT), neptune_frozen=str(self.root),
                     PORTWYN_RUNTIME_OUTPUT_ROOT=str(self.root / "output")) | variables,
            capture_output=True, text=True, timeout=5,
        )

    def assertRejected(self, result):
        # A broken script also ends with an error; it must be the check that failed.
        self.assertIn(result.returncode, (1, 2), result.stderr)
        self.assertNotRegex(result.stderr, "not found|syntax error|unbound variable|No such file")

    def test_files_that_fail_their_hash_check_are_rejected(self):
        for abi in ("arm64ec", "pe32"):
            self.write_lock(abi, range(5, 24))
        self.assertRejected(self.accept(FAKE_CHECK="1"))

    def test_current_components_are_accepted(self):
        for abi in ("arm64ec", "pe32"):
            self.write_lock(abi, range(5, 24))
        result = self.accept()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rc73_style_components_are_rejected(self):
        for abi in ("arm64ec", "pe32"):
            self.write_lock(abi, range(5, 9))
        self.assertRejected(self.accept())

    def test_each_new_patch_is_required_in_both_abis(self):
        for missing in range(9, 24):
            for abi in ("arm64ec", "pe32"):
                with self.subTest(missing=missing, abi=abi):
                    for current in ("arm64ec", "pe32"):
                        patches = set(range(5, 24))
                        if current == abi:
                            patches.remove(missing)
                        self.write_lock(current, sorted(patches))
                    self.assertRejected(self.accept())


if __name__ == "__main__":
    unittest.main()
