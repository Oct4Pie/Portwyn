"""Source release split, draft notes and the Latest rule."""
import base64
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.release import github_build as build, github_release as release
from tools.tests.release.test_source_pins import pack

REPO = "example/portwyn"


def row(tag, draft=False, published="2026-12-01T00:00:00Z", assets=()):
    return {"tag_name": tag, "draft": draft, "published_at": published,
            "assets": [{"name": name} for name in assets]}


class ReleaseNotesTests(unittest.TestCase):
    def test_alpha_notes_lead_with_the_dmg(self):
        text = release.release_notes(REPO, "v0.2.0-alpha.4", 53_600_000)
        self.assertEqual(text, (
            "**[Download Portwyn.dmg](https://github.com/example/portwyn/releases/download/v0.2.0-alpha.4/Portwyn.dmg)** (54 MB)\n\n"
            "Free · Mac with Apple silicon (M1 or later) · macOS 26 or later\n\n"
            "You only need Portwyn.dmg. Portwyn downloads the other files itself when it needs them.\n\n"
            "Source code for this release: [sources-v0.2.0-alpha.4]"
            "(https://github.com/example/portwyn/releases/tag/sources-v0.2.0-alpha.4)\n\n"
            "This is an early test version (alpha). Expect bugs.\n\n"
            "<!-- Review local acceptance, signatures, notices and corresponding sources before publishing. "
            "Write the changes below. -->\n"))

    def test_stable_notes_have_no_early_version_line(self):
        text = release.release_notes(REPO, "v1.0.0", 54_499_999)
        self.assertIn("(54 MB)", text)
        self.assertNotIn("early test", text)
        self.assertIn("beta", release.release_notes(REPO, "v1.1.0-beta.2", 1))

    def test_source_notes_link_back_to_the_main_release(self):
        text = release.source_notes(REPO, "v0.2.0-alpha.4")
        self.assertIn("(https://github.com/example/portwyn/releases/tag/v0.2.0-alpha.4)", text)
        self.assertIn("portwyn-source.tar.gz", text)
        with self.assertRaises(ValueError):
            release.source_notes(REPO, "sources-v0.2.0-alpha.4")


class LatestRuleTests(unittest.TestCase):
    def test_early_releases_are_latest_until_a_stable_release(self):
        rows = [row("v0.2.0-alpha.3"), row("sources-v9.0.0"), row("v1.0.0", draft=True)]
        self.assertEqual(release.latest_flags("v0.2.0-alpha.4", rows), ["--latest"])
        self.assertEqual(release.latest_flags("v0.2.0-alpha.2", rows), ["--latest=false"])
        self.assertEqual(release.latest_flags("v0.2.0", rows), ["--latest"])

    def test_stable_keeps_latest_once_published(self):
        rows = [row("v0.2.0-alpha.4"), row("v0.2.0")]
        for tag in ("v0.3.0-alpha.1", "v0.3.0-beta.1"):
            with self.subTest(tag=tag):
                self.assertEqual(release.latest_flags(tag, rows), ["--prerelease", "--latest=false"])
        self.assertEqual(release.latest_flags("v0.2.1", rows), ["--latest"])
        self.assertEqual(release.latest_flags("v0.1.9", rows), ["--latest=false"])


class SourceReleaseTests(unittest.TestCase):
    def test_source_tag_is_not_a_release_tag(self):
        with self.assertRaises(ValueError):
            build.tag_info("sources-v0.2.0-alpha.4")
        needed = ("runtime-inputs.json", "runtime-inputs.json.sig") + release.runtime_auxiliary_names()
        rows = [[row("sources-v0.2.0-alpha.4", published="2026-12-02T00:00:00Z", assets=needed),
                 row("v0.2.0-alpha.3", published="2026-12-01T00:00:00Z", assets=needed)]]
        fetched = []

        def download(repository, tag, name, output):
            fetched.append(tag)
            (output / name).write_text(json.dumps({"inputs": {"sha256": "fixture"},
                "auxiliary": {name: {} for name in release.runtime_auxiliary_names()}}))
        with patch.object(release, "github_json", return_value=rows), \
             patch.object(release, "download_asset", side_effect=download), \
             patch.object(release, "verify"), \
             patch.object(release, "runtime_inputs", return_value={"sha256": "fixture"}):
            self.assertEqual(release.previous_runtime(REPO, "v0.2.0-alpha.4", "key", "id"), "v0.2.0-alpha.3")
        self.assertEqual(set(fetched), {"v0.2.0-alpha.3"})

    def test_plan_refuses_an_existing_source_release_or_tag(self):
        key = base64.b64encode(bytes(32)).decode()
        env = {"GITHUB_EVENT_NAME": "push", "GITHUB_REPOSITORY": REPO,
               "GITHUB_REF": "refs/tags/v0.2.0-alpha.4",
               "PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY": key, "PORTWYN_UPDATE_PUBLIC_KEY": key,
               "PORTWYN_RUNTIME_MANIFEST_KEY_ID": "runtime", "PORTWYN_UPDATE_KEY_ID": "update",
               "PORTWYN_CODESIGN_IDENTITY": "a" * 40}
        for releases, tags, error in (([[row("sources-v0.2.0-alpha.4", draft=True)]], "", "already exists"),
                                      ([[]], "sources-v0.2.0-alpha.4\n", "source release tag")):
            def git(*args, **kwargs):
                return SimpleNamespace(stdout=tags if args[1] == "tag" else "c" * 40)
            with self.subTest(error=error), patch.dict(os.environ, env), \
                 patch.object(release, "require_clean_checkout"), \
                 patch.object(release, "run", side_effect=git), \
                 patch.object(release, "github_json", return_value=releases), \
                 patch.object(release, "prepare_inputs") as prepare:
                with self.assertRaisesRegex(ValueError, error):
                    release.plan("v0.2.0-alpha.4", None)
                prepare.assert_not_called()

    @staticmethod
    def pins():
        parts = {}
        for part, value, _ in release.source_pins.pins(release.ROOT):
            parts.setdefault(part, []).append(value)
        return [(part, values[0], " ".join(values)) for part, values in parts.items()]

    def sources(self, root):
        directory = root / "sources"
        directory.mkdir()
        archive = directory / "mesa-26.2.tar.xz"
        archive.write_bytes(b"mesa source")
        # Tiny reviewed SDK input; the production source pins have separate exact-byte tests.
        sdk = release.source_pins.sdk_capture_sources
        spec = sdk.settings(release.ROOT).copy()
        capture = directory / spec["archive"]
        capture.write_bytes(b"fixture SDK source")
        spec.update(archive_size=capture.stat().st_size, archive_sha256=build.digest(capture))
        override = patch.object(sdk, "settings", return_value=spec)
        override.start()
        self.addCleanup(override.stop)
        recipes = pack(directory)
        (directory / "portwyn-source.tar.gz").write_bytes(b"portwyn source")
        (directory / "source-delivery.json").write_text(json.dumps({
            "schema_version": 1, "corresponding_source_delivery_complete": True,
            "components": [{"id": part, "revision": value, "archive": other} for part, value, other in self.pins()],
            "files": {f"sources/{capture.name}": {"sha256": spec["archive_sha256"], "size": spec["archive_size"]},
                      "sources/mesa-26.2.tar.xz": {"sha256": build.digest(archive), "size": 11},
                      f"sources/{recipes.name}": {"sha256": build.digest(recipes), "size": recipes.stat().st_size},
                      "initramfs-portwyn": {"sha256": "0" * 64, "size": 1}}}))
        (directory / "SHA256SUMS").write_text(release.asset_checksums(directory))
        return directory

    def test_source_draft_matches_attested_sums_and_delivery(self):
        tag = "v0.2.0-alpha.4"
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(release, "verify_attestation") as attest:
            directory = self.sources(Path(temporary))
            release.verify_sources(directory, tag)
            attest.assert_called_once_with(directory / "SHA256SUMS", "release.yml", tag)
            extra = directory / "extra.tar.gz"
            extra.write_bytes(b"x")
            (directory / "SHA256SUMS").write_text(release.asset_checksums(directory))
            with self.assertRaisesRegex(ValueError, "source-delivery.json"):
                release.verify_sources(directory, tag)
            extra.unlink()
            (directory / "mesa-26.2.tar.xz").write_bytes(b"other bytes")
            with self.assertRaisesRegex(ValueError, "attested SHA256SUMS"):
                release.verify_sources(directory, tag)
            (directory / "SHA256SUMS").write_text(release.asset_checksums(directory))
            with self.assertRaisesRegex(ValueError, "differs from source-delivery.json"):
                release.verify_sources(directory, tag)

    def test_sources_of_an_earlier_version_are_refused(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(release, "verify_attestation"):
            with patch.object(self, "pins", return_value=[("linux", "6.18.52", "")]):
                directory = self.sources(Path(temporary))
            with self.assertRaisesRegex(ValueError, "linux: archive has 6.18.52"):
                release.verify_sources(directory, "v0.2.0-alpha.4")

    def test_missing_source_bundle_archive_is_refused(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(release, "verify_attestation"):
            directory = self.sources(Path(temporary))
            (directory / "portwyn-source.tar.gz").unlink()
            (directory / "SHA256SUMS").write_text(release.asset_checksums(directory))
            with self.assertRaisesRegex(ValueError, "source-delivery.json"):
                release.verify_sources(directory, "v0.2.0-alpha.4")

    def test_workflow_publishes_sources_beside_the_release(self):
        workflow = (Path(__file__).resolve().parents[3] / ".github/workflows/release.yml").read_text()
        self.assertIn('gh release create "sources-$RELEASE_TAG"', workflow)
        self.assertIn('--target "$GITHUB_SHA" --draft --prerelease --latest=false', workflow)
        self.assertIn("verify-sources sources", workflow)
        self.assertIn("subject-path: build/github/sources/SHA256SUMS", workflow)
        self.assertNotIn("--notes '", workflow)


if __name__ == "__main__":
    unittest.main()
