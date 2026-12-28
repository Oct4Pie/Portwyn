"""Exercise paired frozen Proton admission without building or running Wine."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


class Exp11StageTests(unittest.TestCase):
    def test_reuse_checks_all_three_dll_pairs(self):
        source = (ROOT / "scripts/build-proton-guest").read_text()
        block = source[source.index("check_stage_dlls()"):source.index("runtime_lock_matches()")]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "build.lock").write_text("vkd3d_stage_patch_sha256=current\n")
            for abi in ("aarch64-windows", "i386-windows", "x86_64-windows"):
                path = root / "files/lib/wine/vkd3d-proton" / abi
                path.mkdir(parents=True)
                (path / "d3d12.dll").write_bytes(b"loader")
                (path / "d3d12core.dll").write_bytes(b"PORTWYN_VKD3D_STAGE_CACHE")

            def run(command):
                return subprocess.run(["sh", "-eu", "-c", block + command], cwd=root,
                    env=dict(os.environ, vkd3d_stage_patch="0032", vkd3d_stage_patch_sha256="current"),
                    capture_output=True, text=True, timeout=5)

            good = run("stage_dll_hashes . >artifacts.lock; stage_cache_matches .")
            self.assertEqual(good.returncode, 0, good.stderr)
            lock = root / "artifacts.lock"
            rows = lock.read_text().splitlines(keepends=True)
            self.assertEqual(len(rows), 6)
            lock.write_text("".join(rows[:2]))
            self.assertNotEqual(run("stage_cache_matches .").returncode, 0)
            lock.write_text("".join(rows))
            dlls = root / "files/lib/wine/vkd3d-proton/i386-windows"
            (dlls / "d3d12.dll").write_bytes(b"old loader")
            self.assertNotEqual(run("stage_cache_matches .").returncode, 0)
            (dlls / "d3d12core.dll").write_bytes(b"old core")
            self.assertNotEqual(run("stage_dll_hashes . >artifacts.lock; stage_cache_matches .").returncode, 0)
            self.assertEqual(run("vkd3d_stage_patch=; stage_cache_matches .").returncode, 0)


class FrozenProtonTests(unittest.TestCase):
    def setUp(self):
        results = ROOT / "build/results/prerelease-proton-packaging-tests"
        results.mkdir(parents=True, exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(dir=results)
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        source = (ROOT / "scripts/build-runtime-guest").read_text()
        start = source.index('if test -n "$proton_frozen"; then')
        stop = source.index('\nvenus_runtime=', start)
        self.block = """set -eu
shasum() {
    if test "${3:-}" = -c; then return "${FAKE_CHECK:-0}"; fi
    printf 'fixture-digest  fixture\\n'
}
python3() {
    case "$1" in */tools/lib/patch_identity.py) printf 'fixture-digest  fixture\\n' ;; *) command python3 "$@" ;; esac
}
""" + source[start:stop]
        self.lock = ("proton_revision=5b89db940e0ebe3a137a6009a3589232fe084c09\n"
                     "fex_revision=1cc4b93e7a71c883ec021b71359f136394dc1f3c\n"
                     "fex_description=FEX-2607\n")
        # Valid fixture for unrelated metadata; cases below independently remove
        # the targeted upstream fix, paired artifact, or stable-source identity.
        self.lock += "".join(key + "=fixture-digest\n" for key in
                             re.findall(r"(\w+_sha256):(?:proton|fex|dxvk)/", self.block))
        (self.root / "build.lock").write_text(self.lock)
        for name in ("libarm64ecfex", "libwow64fex"):
            for directory, suffix in (("files/lib/wine/aarch64-unix", ".so"),
                    ("files/lib/wine/aarch64-windows", ".dll"),
                    ("files/share/default_pfx_arm64/drive_c/windows/system32", ".dll")):
                path = self.root / directory / (name + suffix)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes((name + suffix).encode())

    def accept(self, **variables):
        return subprocess.run(["sh", "-c", self.block],
            env=dict(os.environ, project_dir=str(ROOT), proton_frozen=str(self.root),
                     PORTWYN_PROTON_PROFILE="stable", PORTWYN_RUNTIME_OUTPUT_ROOT=str(self.root / "out"))
                | variables, capture_output=True, text=True, timeout=5)

    def assertRejected(self, result):
        # A broken script also ends with an error; it must be the check that failed.
        self.assertIn(result.returncode, (1, 2), result.stderr)
        self.assertNotRegex(result.stderr, "not found|syntax error|unbound variable|No such file")

    def test_files_that_fail_their_hash_check_are_rejected(self):
        self.assertRejected(self.accept(FAKE_CHECK="1"))

    def test_current_paired_component_is_accepted(self):
        result = self.accept()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_missing_process_path_fix_is_rejected(self):
        (self.root / "build.lock").write_text(self.lock.replace(
            "fex_process_config_path_patch_sha256=fixture-digest\n", ""))
        self.assertRejected(self.accept())

    def test_whole_other_fex_pin_is_not_mixed(self):
        (self.root / "build.lock").write_text(self.lock.replace("FEX-2607", "FEX-2610"))
        self.assertRejected(self.accept())

    def test_missing_unix_side_of_either_pair_is_rejected(self):
        for name in ("libarm64ecfex", "libwow64fex"):
            with self.subTest(name=name):
                path = self.root / "files/lib/wine/aarch64-unix" / (name + ".so")
                original = path.read_bytes()
                path.unlink()
                self.assertRejected(self.accept())
                path.write_bytes(original)

    def test_stale_default_prefix_copy_is_rejected(self):
        prefix = self.root / "files/share/default_pfx_arm64/drive_c/windows/system32"
        for name in ("libarm64ecfex", "libwow64fex"):
            with self.subTest(name=name):
                path = prefix / (name + ".dll")
                original = path.read_bytes()
                path.write_bytes(b"old bridge")
                self.assertRejected(self.accept())
                path.write_bytes(original)

    def test_frozen_component_requires_isolated_stable_output(self):
        for variables in ({"PORTWYN_RUNTIME_OUTPUT_ROOT": ""},
                          {"PORTWYN_PROTON_PROFILE": "fex-2610-candidate"},
                          {"proton_frozen": "relative/runtime"}):
            with self.subTest(variables=variables):
                self.assertRejected(self.accept(**variables))


if __name__ == "__main__":
    unittest.main()
