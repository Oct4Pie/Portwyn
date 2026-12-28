"""CPU-only tests for explicit deployment targets in offline Metal packages."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools.build import metal_gpu_package as package


class DeploymentTargetTests(unittest.TestCase):
    def test_capture_os_version_reaches_the_actual_translator_command(self):
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory)
            (capture / "scripts").mkdir()
            (capture / "scripts" / "example.mtl4-json").write_text(
                json.dumps({"libraries": [], "pipeline_descriptors": {}}))
            (capture / "device.json").write_text(json.dumps({"os": "Version 27.0 (Build 26A5378n)"}))
            archive = capture / "result.metalarc"
            with patch.object(package.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, "", "")) as run:
                summary = package.build(capture, archive, ["applegpu_g15s"])
                run.assert_called_once_with(
                    ["xcrun", "metal-tt", "-macos-version-min", "27.0",
                     "-arch", "applegpu_g15s", str(archive.with_suffix(".mtl4-json")), "-o", str(archive)],
                    capture_output=True, text=True)
            self.assertEqual(summary["macos_version_min"], "27.0")

    def test_older_capture_requires_explicit_target_when_metadata_is_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory)
            with self.assertRaisesRegex(ValueError, "specify --macos-version-min"):
                package.deployment_target(capture)
            self.assertEqual(package.deployment_target(capture, "26.1.2"), "26.1.2")
            with self.assertRaisesRegex(ValueError, "invalid macOS deployment target"):
                package.deployment_target(capture, "latest")

    def test_point_version_and_explicit_override(self):
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory)
            (capture / "device.json").write_text(json.dumps({"os": "Version 27.0.1 (Build 26A434)"}))
            self.assertEqual(package.deployment_target(capture), "27.0.1")
            self.assertEqual(package.deployment_target(capture, "27.0"), "27.0")


if __name__ == "__main__":
    unittest.main()
