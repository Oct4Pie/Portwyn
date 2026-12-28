"""Tests that make a repository leave the one the caller's git variables name alone."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

from tools.tests.lib import own_repository

ROOT = Path(__file__).resolve().parents[3]
# Short ones: commits, submodules, worktrees, a builder script and git inside our own code.
CASES = (
    "build.test_build_cache.BuildCacheTests.test_app_only_rebuild_is_refused_when_a_runtime_input_changed",
    "build.test_build_checkout.BuildCheckoutTests.test_linked_main_is_rejected",
    "build.test_build_zink_guest", "build.test_leftovers.Leftovers.test_a_half_patched_checkout_is_put_back",
    "build.test_meson_packages", "build.test_patched_source",
    "build.test_step_inputs.Changes", "lib.test_migrate_patch_locks", "media.test_proton_media_selection",
    "lib.test_patch_manifest.Repository.test_source_archive_inside_another_checkout_uses_its_own_files",
    "release.test_release_runner_cache.RunnerCacheTests.test_restored_sources_accept_new_worktrees",
)


class OwnRepository(unittest.TestCase):
    def setUp(self):
        own_repository.own_repository(self)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.caller = self.root / "caller"
        self.caller.mkdir()
        (self.caller / "a").write_text("one\n")
        for command in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "first"]):
            self.git(self.caller, *command)
        git = self.caller / ".git"
        self.exported = {**os.environ, "GIT_DIR": str(git), "GIT_COMMON_DIR": str(git), "GIT_WORK_TREE": str(self.caller),
                         "GIT_INDEX_FILE": str(git / "index"), "GIT_OBJECT_DIRECTORY": str(git / "objects")}

    def git(self, folder, *command, **more):
        # A commit may leave maintenance running, whose lock file comes and goes.
        subprocess.run(["git", "-C", folder, "-c", "user.name=t", "-c", "user.email=t@t", "-c", "maintenance.auto=false",
                        *command], check=True, **more)

    def contents(self):
        return {path.relative_to(self.caller): path.read_bytes() for path in self.caller.rglob("*") if path.is_file()}

    def test_the_callers_repository_stays_as_it_is(self):
        before = self.contents()
        result = subprocess.run([sys.executable, "-B", "-m", "unittest", *(f"tools.tests.{case}" for case in CASES)],
                                cwd=ROOT, env=self.exported, capture_output=True, text=True)
        after = self.contents()
        self.assertEqual([str(name) for name in {*before, *after} if before.get(name) != after.get(name)], [])
        self.assertEqual(result.returncode, 0, result.stderr)
        # Without the helper, the same variables do reach it.
        other = self.root / "other"
        other.mkdir()
        self.git(other, "commit", "-q", "--allow-empty", "-m", "one", env=self.exported)
        self.assertNotEqual(self.contents(), before)

    def test_every_variable_git_names_is_removed(self):
        names = subprocess.check_output(["git", "rev-parse", "--local-env-vars"], text=True).split()
        self.assertEqual(set(names) - set(own_repository.NAMES), set())

    def test_every_test_that_makes_a_repository_uses_the_helper(self):
        for path in (ROOT / "tools/tests").rglob("test_*.py"):
            text = path.read_text()
            if re.search(r"""["']init["'], *["']-q|git\(["']init["']|git init|["']git["'], ["'](init|clone)["']""", text):
                with self.subTest(path.name):
                    self.assertTrue("own_repository(self)" in text)


if __name__ == "__main__":
    unittest.main()
