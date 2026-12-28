"""Exercise bundle checkout policy with disposable Git repositories only."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.build.build_checkout import CheckoutError, require_main_checkout, source_revision
from tools.tests.lib.own_repository import own_repository

ROOT = Path(__file__).resolve().parents[3]


@unittest.skipUnless(shutil.which("git"), "git is required")
class BuildCheckoutTests(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        temporary = tempfile.TemporaryDirectory(prefix="portwyn-build-checkout-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.primary = self.root / "primary"
        self.environment = dict(
            os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
            GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@localhost",
            GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@localhost",
        )
        self.git("init", "-q", str(self.primary))
        self.git("-C", str(self.primary), "symbolic-ref", "HEAD", "refs/heads/main")
        for name in ("scripts/build/app/build-macos-app", "scripts/build/app/build-candidate-app",
                     "tools/build/build_checkout.py"):
            # Some source distributions omit the local candidate wrapper.
            if name == "scripts/build/app/build-candidate-app" and not (ROOT / name).is_file():
                continue
            target = self.primary / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, target)
        self.git("-C", str(self.primary), "add", "scripts", "tools")
        self.git("-C", str(self.primary), "commit", "-qm", "fixture")

    def git(self, *arguments):
        return subprocess.run(
            ["git", *arguments], env=self.environment, capture_output=True,
            text=True, check=True, timeout=20,
        )

    def linked_main(self):
        self.git("-C", str(self.primary), "checkout", "-qb", "development")
        linked = self.root / "linked"
        self.git("-C", str(self.primary), "worktree", "add", "-q", str(linked), "main")
        return linked

    def test_uncommitted_files_are_refused_or_named(self):
        head = self.git("-C", str(self.primary), "rev-parse", "HEAD").stdout.strip()
        with patch.dict(os.environ, {"PORTWYN_ALLOW_UNCOMMITTED": "", "PORTWYN_RELEASE_BUILD": ""}):
            self.assertEqual(source_revision(self.primary), head)
            (self.primary / "notes.txt").write_text("not shipped")
            self.assertEqual(source_revision(self.primary), head)
            (self.primary / "guest").mkdir()
            (self.primary / "guest/new").write_text("shipped")
            with self.assertRaisesRegex(CheckoutError, r"(?s)\?\? guest/new.*1 uncommitted"):
                source_revision(self.primary)
            self.assertEqual(require_main_checkout(self.primary), self.primary)
            os.environ["PORTWYN_ALLOW_UNCOMMITTED"] = "1"
            self.assertEqual(source_revision(self.primary), head + "-modified")
            os.environ["PORTWYN_RELEASE_BUILD"] = "1"
            with self.assertRaisesRegex(CheckoutError, "uncommitted"):
                source_revision(self.primary)

    def test_primary_main_and_its_symlink_alias_are_accepted(self):
        self.assertEqual(require_main_checkout(self.primary), self.primary)
        alias = self.root / "alias"
        alias.symlink_to(self.primary, target_is_directory=True)
        self.assertEqual(require_main_checkout(alias), self.primary)

    def test_primary_other_branch_is_rejected(self):
        self.git("-C", str(self.primary), "checkout", "-qb", "feature")
        with self.assertRaisesRegex(CheckoutError, "branch main"):
            require_main_checkout(self.primary)

    def test_detached_head_is_rejected(self):
        self.git("-C", str(self.primary), "checkout", "-q", "--detach")
        with self.assertRaisesRegex(CheckoutError, "branch main"):
            require_main_checkout(self.primary)

    def test_hosted_release_accepts_only_clean_matching_tag(self):
        self.git("-C", str(self.primary), "tag", "v0.2.0-alpha.1")
        self.git("-C", str(self.primary), "checkout", "-q", "--detach")
        with patch.dict(os.environ, GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="github-hosted",
                        GITHUB_EVENT_NAME="workflow_dispatch", RELEASE_TAG="v0.2.0-alpha.1"):
            self.assertEqual(require_main_checkout(self.primary), self.primary)
            (self.primary / "scripts/build/app/build-macos-app").write_text("changed")
            with self.assertRaisesRegex(CheckoutError, "tracked changes"):
                require_main_checkout(self.primary)
        with patch.dict(os.environ, GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="github-hosted",
                        GITHUB_EVENT_NAME="workflow_dispatch", RELEASE_TAG="v0.2.0"):
            with self.assertRaisesRegex(CheckoutError, "alpha"):
                require_main_checkout(self.primary)

    def test_self_hosted_release_requires_runner_and_clean_matching_tag(self):
        self.git("-C", str(self.primary), "tag", "v0.2.0-alpha.3")
        self.git("-C", str(self.primary), "checkout", "-q", "--detach")
        with patch.dict(os.environ, GITHUB_ACTIONS="true", RUNNER_ENVIRONMENT="self-hosted",
                        GITHUB_EVENT_NAME="push", RELEASE_TAG="v0.2.0-alpha.3",
                        PORTWYN_RELEASE_RUNNER="0", PORTWYN_RELEASE_BUILD="1"):
            with self.assertRaisesRegex(CheckoutError, "branch main"):
                require_main_checkout(self.primary)
            with patch.dict(os.environ, PORTWYN_RELEASE_RUNNER="1", PORTWYN_RELEASE_BUILD="0"):
                with self.assertRaisesRegex(CheckoutError, "branch main"):
                    require_main_checkout(self.primary)
            with patch.dict(os.environ, PORTWYN_RELEASE_RUNNER="1"):
                self.assertEqual(require_main_checkout(self.primary), self.primary)
                app_builder = self.primary / "scripts/build/app/build-macos-app"
                original = app_builder.read_bytes()
                app_builder.write_text("changed")
                with self.assertRaisesRegex(CheckoutError, "tracked changes"):
                    require_main_checkout(self.primary)
                app_builder.write_bytes(original)
                self.git("-C", str(self.primary), "commit", "--allow-empty", "-qm", "other commit")
                with self.assertRaisesRegex(CheckoutError, "release tag does not match"):
                    require_main_checkout(self.primary)

    def test_linked_main_is_rejected(self):
        with self.assertRaisesRegex(CheckoutError, "linked worktree"):
            require_main_checkout(self.linked_main())

    def test_subdirectory_and_non_git_directory_are_rejected(self):
        with self.assertRaisesRegex(CheckoutError, "primary checkout"):
            require_main_checkout(self.primary / "scripts")
        with self.assertRaisesRegex(CheckoutError, "primary Git checkout"):
            require_main_checkout(self.root)

    def test_exported_repository_variables_cannot_hide_linked_checkout(self):
        linked = self.linked_main()
        with patch.dict(os.environ, {
            "GIT_DIR": str(self.primary / ".git"),
            "GIT_WORK_TREE": str(self.primary),
            "GIT_COMMON_DIR": str(self.primary / ".git"),
        }):
            with self.assertRaisesRegex(CheckoutError, "linked worktree"):
                require_main_checkout(linked)

    def test_available_builders_refuse_linked_main_before_build_or_storage_access(self):
        linked = self.linked_main()
        output = self.root / "never-created"
        for name, arguments in (
            ("build-macos-app", [str(output / "Portwyn.app")]),
            ("build-candidate-app", ["--output", str(output / "Portwyn.app")]),
        ):
            if name == "build-candidate-app" and not (ROOT / "scripts/build/app" / name).is_file():
                continue
            with self.subTest(builder=name):
                result = subprocess.run(
                    ["/bin/bash", str(linked / "scripts/build/app" / name), *arguments],
                    env=self.environment, text=True, capture_output=True,
                    check=False, timeout=15,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("linked worktree", result.stderr)
                self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
