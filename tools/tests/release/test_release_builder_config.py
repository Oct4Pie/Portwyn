"""Run the real macOS builder's release guard before any compilation or mutation."""
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


@unittest.skipUnless(sys.platform == "darwin", "requires macOS builder commands")
class ReleaseBuilderConfigTests(unittest.TestCase):
    def run_guard(self, identity, support="", cache="", overrides=None):
        with tempfile.TemporaryDirectory(prefix="portwyn-release-guard-") as temporary:
            root = Path(temporary)
            requirement = root / "requirement.json"
            requirement.write_text(json.dumps({
                "format_version": 1,
                "runtime_version": "guard-test",
                "package_size": 1,
                "package_sha256": "0" * 64,
                # Syntax-only fixture: the guard must fail without fetching it.
                "package_url": "https://releases.example.com/runtime.tar.zst",
            }))
            env = os.environ.copy()
            for name in ("PORTWYN_RUNTIME_PACKAGE", "PORTWYN_RUNTIME_PACKAGE_URL", "PORTWYN_RUNTIME_VERIFY_PACKAGE"):
                env.pop(name, None)
            env.pop("DISPLAY", None)
            env.update({
                "PORTWYN_RELEASE_BUILD": "1",
                "PORTWYN_RUNTIME_REQUIREMENT": str(requirement),
                "PORTWYN_RUNTIME_VERSION": "guard-test",
                "PORTWYN_CODESIGN_IDENTITY": identity,
                "PORTWYN_TEST_APPLICATION_SUPPORT_ROOT": support,
                "PORTWYN_TEST_CACHE_ROOT": cache,
            })
            env.update(overrides or {})
            app = root / "Portwyn.app"
            result = subprocess.run([str(ROOT / "scripts/build/app/build-macos-app"), str(app)],
                                    cwd=ROOT, env=env, text=True, capture_output=True,
                                    timeout=15, check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(app.exists())
            return result.stdout + result.stderr

    def test_release_builder_rejects_adhoc_identity(self):
        self.assertIn("ad-hoc", self.run_guard("-"))

    def test_release_builder_rejects_embedded_qualification_roots(self):
        # A label is sufficient here: this must fail before codesign is called.
        result = self.run_guard("Developer ID Application: Guard Fixture", support="/tmp/test-support")
        self.assertIn("test", result.lower())

    def test_verification_package_cannot_replace_a_package_input(self):
        result = self.run_guard("-", overrides={
            "PORTWYN_RUNTIME_PACKAGE": "/unused/full.tar.zst",
            "PORTWYN_RUNTIME_VERIFY_PACKAGE": "/unused/other.tar.zst"})
        self.assertIn("requires a reviewed requirement and no package input", result)

    def test_verification_package_requires_an_absolute_path(self):
        result = self.run_guard("-", overrides={"PORTWYN_RUNTIME_VERIFY_PACKAGE": "relative.tar.zst"})
        self.assertIn("PORTWYN_RUNTIME_VERIFY_PACKAGE must be absolute", result)


if __name__ == "__main__":
    unittest.main()
