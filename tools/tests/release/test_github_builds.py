"""Release policy, cache integrity and notarization command regressions."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import shutil
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.release import github_build as build, github_release as release, macos_distribution as distribution

ROOT = Path(__file__).resolve().parents[3]


class ReleasePolicyTests(unittest.TestCase):
    def test_runtime_reuse_preserves_symbols_and_rejects_tampering(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);remote=root/'remote';remote.mkdir()
            payload=b'full package fixture'
            part=remote/'PortwynRuntime-test.part000';part.write_bytes(payload)
            requirement=dict(format_version=1,runtime_version='5',
                package_url='https://github.com/fixture/repo/releases/download/v0.0.9/runtime.tar.zst',
                package_size=len(payload),package_sha256=hashlib.sha256(payload).hexdigest(),
                package_parts=[dict(url='https://example.invalid/'+part.name,size=len(payload),sha256=build.digest(part))])
            for name in release.runtime_auxiliary_names(): (remote/name).write_bytes(name.encode())
            record=dict(inputs={'sha256':'fixture'},requirement=requirement,auxiliary={
                name:dict(size=(remote/name).stat().st_size,sha256=build.digest(remote/name))
                for name in release.runtime_auxiliary_names()})
            (remote/'runtime-inputs.json').write_text(json.dumps(record))
            (remote/'runtime-inputs.json.sig').write_bytes(b'fixture signature')
            def download(repository,tag,name,output):
                import shutil
                shutil.copyfile(remote/name,output/name)
            def fetch(url,path,expected): path.write_bytes(payload)
            with patch.object(release,'download_asset',side_effect=download),patch.object(release,'verify'), \
                 patch.object(release,'runtime_inputs',return_value={'sha256':'fixture'}), \
                 patch.object(release,'fetch',side_effect=fetch),patch.object(release,'run') as commands, \
                 patch.object(release.runtime_release_gate,'inspect_package'),patch.dict(os.environ,
                    GITHUB_REPOSITORY='fixture/repo',PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH='fixture.pub',
                    PORTWYN_RUNTIME_MANIFEST_KEY_ID='fixture'):
                release.reuse('v0.1.0',root/'valid')
                commands.assert_called_once_with(
                    'gh', 'attestation', 'verify', root/'valid/runtime.tar.zst', '--repo', 'fixture/repo',
                    '--cert-identity', 'https://github.com/fixture/repo/.github/workflows/runtime-build.yml@refs/tags/v0.0.9',
                    '--source-ref', 'refs/tags/v0.0.9')
                symbols=release.runtime_auxiliary_names()[-1]
                self.assertEqual((root/'valid'/symbols).read_bytes(),(remote/symbols).read_bytes())
                (remote/symbols).write_bytes(b'changed symbols')
                with self.assertRaisesRegex(ValueError,'auxiliary identity'):
                    release.reuse('v0.1.0',root/'tampered')

    def test_asset_verification_refuses_a_changed_part(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            runtime, assets = root / "runtime", root / "assets"
            runtime.mkdir(); assets.mkdir()
            part = assets / "PortwynRuntime-test.part000"
            part.write_bytes(b"compressed fragment")
            requirement = {"format_version": 1, "runtime_version": "5",
                "package_url": "https://github.com/example/portwyn/releases/download/v0.2.0/runtime.tar.zst",
                "package_size": part.stat().st_size, "package_sha256": build.digest(part),
                "package_parts": [{"url": "https://example.com/" + part.name,
                                   "size": part.stat().st_size, "sha256": build.digest(part)}]}
            auxiliary = {}
            for name in release.runtime_auxiliary_names():
                artifact = assets / name
                artifact.write_bytes(name.encode())
                auxiliary[name] = {"size": artifact.stat().st_size, "sha256": build.digest(artifact)}
            (runtime / "runtime-inputs.json").write_text(json.dumps({"requirement": requirement,
                "inputs": {"sha256": "fixture"}, "auxiliary": auxiliary}))
            (runtime / "runtime-requirement.json").write_text(json.dumps(requirement))
            (runtime / "runtime.tar.zst").write_bytes(b"complete compressed package")
            with patch.object(release, "verify"), patch.object(release.runtime_release_gate, "inspect_package"), \
                 patch.object(release, "verify_attestation"), patch.dict(os.environ,
                    PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY="public", PORTWYN_RUNTIME_MANIFEST_KEY_ID="key-id",
                    EXPECTED_RUNTIME_INPUT_HASH="fixture", GITHUB_REPOSITORY="example/portwyn"):
                release.verify_assets(assets, runtime)
                with self.assertRaisesRegex(ValueError, "release tag"):
                    release.verify_assets(assets, runtime, "v0.2.1")
                part.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "part identity"):
                    release.verify_assets(assets, runtime)

    def test_source_archive_rejects_inherited_parent_repository(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "export"
            root.mkdir()
            with patch.object(build, "ROOT", root), patch.object(build, "run", return_value=SimpleNamespace(
                    stdout=str(root.parent) + "\n")) as commands:
                with self.assertRaisesRegex(ValueError, "parent Git repository"):
                    build.source_archive(root / "source.tar.gz")
                self.assertEqual(commands.call_count, 1)

    def test_runtime_digest_ignores_app_and_host_toolchains_but_tracks_guest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            names = ["crates/portwyn-app/src/app_updates.rs", "config/github-host-toolchains.json", "guest/runtime/proton-run"]
            for name in names:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("original")
            with patch.object(build, "ROOT", root), patch.object(build, "run", return_value=SimpleNamespace(
                    stdout=("\0".join(names) + "\0").encode())):
                before = build.runtime_inputs()["sha256"]
                (root / names[0]).write_text("new UI")
                (root / names[1]).write_text("new file entry")
                self.assertEqual(before, build.runtime_inputs()["sha256"])
                (root / names[2]).write_text("new routing")
                self.assertNotEqual(before, build.runtime_inputs()["sha256"])

    def test_semver_precedence_and_strict_channels(self):
        tags = ["v0.2.0-alpha.2", "v0.2.0-alpha.10", "v0.2.0-beta.1", "v0.2.0"]
        rows = [build.tag_info(tag) for tag in tags]
        self.assertEqual(rows, sorted(rows, key=lambda row: row["precedence"]))
        self.assertEqual([r["channel"] for r in rows], ["alpha", "alpha", "beta", "stable"])
        for value in ["v01.2.0", "v1.2.3-alpha.01", "v1.2.3-rc.1", "v1.2.3+test", "$(touch nope)"]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                build.tag_info(value)

    def test_update_feed_binds_dmg_identity_and_short_expiry(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / 'Portwyn.dmg').write_bytes(b'dmg')
            with patch.object(release, 'sign'), patch.object(release, 'verify'), \
                 patch.object(release.time, 'time', return_value=1000), \
                 patch.dict(os.environ, {'GITHUB_REPOSITORY': 'example/portwyn',
                                         'PORTWYN_UPDATE_KEY_ID': 'updates',
                                         'PORTWYN_UPDATE_PUBLIC_KEY': 'unused'}):
                release.feed('v0.3.0-beta.1', directory)
            record = json.loads((directory / 'beta.json').read_text())
        self.assertEqual(record['expires_unix'], 1000 + 180 * 86400)
        self.assertEqual((record['size'], record['sha256']), (3, hashlib.sha256(b'dmg').hexdigest()))

    def test_manual_stable_build_rejected_before_network(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(release, "ROOT", Path(temporary)), \
             patch.dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch"), \
             patch.object(release, "github_json") as network:
            with self.assertRaisesRegex(ValueError, "alpha"):
                release.plan("v0.2.0", Path(temporary) / "plan.json")
            network.assert_not_called()

    def test_manual_alpha_build_requires_the_tag_ref(self):
        with patch.dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/main"), \
             patch.object(release, "require_clean_checkout") as checkout:
            with self.assertRaisesRegex(ValueError, "select the release tag itself"):
                release.plan("v0.2.0-alpha.1", None)
            checkout.assert_not_called()

    def test_plan_leaves_runner_held_inputs_to_the_release_mac(self):
        key = base64.b64encode(bytes(32)).decode()
        env = {"GITHUB_EVENT_NAME": "push", "GITHUB_REPOSITORY": "example/portwyn",
               "GITHUB_REF": "refs/tags/v0.2.0-alpha.1",
               "PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY": key, "PORTWYN_UPDATE_PUBLIC_KEY": key,
               "PORTWYN_RUNTIME_MANIFEST_KEY_ID": "runtime", "PORTWYN_UPDATE_KEY_ID": "update",
               "PORTWYN_CODESIGN_IDENTITY": "a" * 40, "PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY_PATH": "key"}
        def git(*args, **kwargs):
            return SimpleNamespace(stdout="" if args[1] == "tag" else "c" * 40)
        for on_runner, sha, prepared, error in (("true", "b" * 64, False, None),
                                                ("true", "", False, "PORTWYN_RELEASE_INPUTS_SHA256"),
                                                ("", "b" * 64, True, None)):
            with self.subTest(on_runner=on_runner, sha=bool(sha)), \
                 tempfile.TemporaryDirectory() as temporary, \
                 patch.dict(os.environ, dict(env, PORTWYN_RELEASE_INPUTS_ON_RUNNER=on_runner,
                                             PORTWYN_RELEASE_INPUTS_SHA256=sha)), \
                 patch.object(release, "require_clean_checkout"), \
                 patch.object(release, "run", side_effect=git), \
                 patch.object(release, "github_json", return_value=[[]]), \
                 patch.object(release, "previous_runtime", return_value=None), \
                 patch.object(release, "prepare_inputs") as prepare:
                output = Path(temporary) / "plan.json"
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        release.plan("v0.2.0-alpha.1", output)
                else:
                    release.plan("v0.2.0-alpha.1", output)
                    self.assertTrue(json.loads(output.read_text())["runtime_changed"])
                self.assertEqual(prepare.called, prepared)

    def test_plan_refuses_a_tag_that_is_not_on_main(self):
        key = base64.b64encode(bytes(32)).decode()
        env = {"GITHUB_EVENT_NAME": "push", "GITHUB_REPOSITORY": "example/portwyn",
               "GITHUB_REF": "refs/tags/v0.2.0-alpha.1",
               "PORTWYN_RUNTIME_MANIFEST_PUBLIC_KEY": key, "PORTWYN_UPDATE_PUBLIC_KEY": key,
               "PORTWYN_RUNTIME_MANIFEST_KEY_ID": "runtime", "PORTWYN_UPDATE_KEY_ID": "update",
               "PORTWYN_CODESIGN_IDENTITY": "a" * 40}
        def git(*args, **kwargs):
            if args[1] == "merge-base":
                self.assertEqual(args[2:], ("--is-ancestor", "c" * 40, "refs/remotes/origin/main"))
                raise subprocess.CalledProcessError(1, args)
            return SimpleNamespace(stdout="c" * 40)
        with patch.dict(os.environ, env), patch.object(release, "require_clean_checkout"), \
             patch.object(release, "run", side_effect=git), \
             patch.object(release, "github_json") as network:
            with self.assertRaisesRegex(ValueError, "origin/main"):
                release.plan("v0.2.0-alpha.1", None)
            network.assert_not_called()

    def test_draft_rejects_an_extra_asset_or_mismatched_feed(self):
        tag = "v0.2.0-alpha.1"
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ,
                GITHUB_REPOSITORY="example/portwyn", PORTWYN_UPDATE_KEY_ID="updates", PORTWYN_UPDATE_PUBLIC_KEY="public"), \
             patch.object(release, "sign"), patch.object(release, "verify"), \
             patch.object(release, "verify_attestation") as attest:
            directory = Path(temporary)
            dmg = directory / "Portwyn.dmg"
            dmg.write_bytes(b"dmg")
            release.feed(tag, directory)
            sums = directory / "SHA256SUMS"
            sums.write_text(release.asset_checksums(directory))
            release.verify_draft(directory, tag)
            self.assertEqual([call.args for call in attest.call_args_list],
                             [(sums, "release.yml", tag), (dmg, "release.yml", tag)])
            extra = directory / "extra.zip"
            extra.touch()
            with self.assertRaisesRegex(ValueError, "attested SHA256SUMS"):
                release.verify_draft(directory, tag)
            extra.unlink()
            dmg.write_bytes(b"different dmg")
            sums.write_text(release.asset_checksums(directory))
            with self.assertRaisesRegex(ValueError, "signed channel feed"):
                release.verify_draft(directory, tag)

    def test_component_key_reuses_unrelated_changes_but_tracks_source_pin(self):
        with patch.object(build, "runtime_inputs", return_value={"files": {
            "scripts/build/guest/build-linux-4k": "a", "tools/containers/linux-kernel-builder/Dockerfile": "b",
            "guest/runtime/proton-run": "c"}}) as inputs:
            first = build.component_key("kernel")
            inputs.return_value["files"]["guest/runtime/proton-run"] = "changed"
            self.assertEqual(first, build.component_key("kernel"))
            inputs.return_value["files"]["scripts/build/guest/build-linux-4k"] = "changed"
            self.assertNotEqual(first, build.component_key("kernel"))

    def test_component_archive_roundtrip_and_tampering(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            relative = "build/runtime/fixture"
            path = root / relative
            path.mkdir(parents=True)
            (path / "tool").write_bytes(b"compiled bytes")
            with patch.object(build, "ROOT", root), patch.object(build, "CACHE", root / "build"), \
                 patch.dict(build.COMPONENTS, fixture=([], [relative])), \
                 patch.object(build, "ASSEMBLY_COMPONENTS", {"fixture"}), \
                 patch.object(build, "component_key", return_value="input-hash"):
                archive = root / "component.tar.gz"
                build.pack_component("fixture", archive)
                build.verify_components()
                (path / "tool").write_bytes(b"tampered")
                with self.assertRaisesRegex(ValueError, "hash mismatch"):
                    build.verify_components()
                build.unpack_component(archive)
                build.verify_components()

    def test_archive_path_traversal_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = root / "bad.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                info = tarfile.TarInfo("build/../../outside")
                info.size = 4
                output.addfile(info, io.BytesIO(b"data"))
            with patch.object(build, "ROOT", root), self.assertRaises(tarfile.TarError):
                build.unpack_component(archive)
            self.assertFalse((root.parent / "outside").exists())

    def test_release_source_inputs_fail_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            payload = root / "payload"
            payload.mkdir()
            (payload / "source-delivery.json").write_text(json.dumps({
                "schema_version": 1, "corresponding_source_delivery_complete": False}))
            archive = root / "input.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                output.add(payload / "source-delivery.json", arcname="source-delivery.json")
            cache = root / "cache"
            with patch.object(release, "CACHE", cache), patch.dict(os.environ, {
                "PORTWYN_RELEASE_INPUTS_URL": archive.as_uri(),
                "PORTWYN_RELEASE_INPUTS_SHA256": build.digest(archive)}):
                (cache / "github").mkdir(parents=True)
                import shutil
                shutil.copyfile(archive, cache / "github/release-inputs.tar.gz")
                with self.assertRaisesRegex(ValueError, "corresponding-source"):
                    release.prepare_inputs()

    def test_runner_release_inputs_file_is_hash_checked_and_runner_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = root / "input.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                info = tarfile.TarInfo("source-delivery.json")
                body = json.dumps({"schema_version": 1,
                                   "corresponding_source_delivery_complete": False}).encode()
                info.size = len(body)
                output.addfile(info, io.BytesIO(body))
            for runner, sha, error in (("0", build.digest(archive), "only read on the release Mac"),
                                       ("1", "0" * 64, "checksum mismatch"),
                                       ("1", build.digest(archive), "corresponding-source")):
                with self.subTest(runner=runner, sha=sha[:4]), \
                     patch.object(release, "CACHE", root / f"cache-{runner}-{sha[:4]}"), \
                     patch.object(release, "fetch") as fetch, \
                     patch.dict(os.environ, {"PORTWYN_RELEASE_INPUTS_FILE": str(archive),
                                             "PORTWYN_RELEASE_RUNNER": runner,
                                             "PORTWYN_RELEASE_INPUTS_SHA256": sha}):
                    with self.assertRaisesRegex(ValueError, error):
                        release.prepare_inputs()
                    fetch.assert_not_called()

    def test_workflows_are_pinned_and_isolate_releases(self):
        source = (ROOT / ".github/workflows/ci.yml").read_text()
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        runtime = (ROOT / ".github/workflows/runtime-build.yml").read_text()
        for text in [source, workflow, runtime]:
            self.assertNotIn("pull_request" + "_target", text)
            import re
            for action in re.findall(r"uses: (actions/[^\s]+)", text):
                self.assertRegex(action, r"@[0-9a-f]{40}$")
        self.assertNotIn("secrets.", source)
        self.assertNotIn("build-runtime-guest", source)
        self.assertNotIn("release create", source)
        self.assertIn("tags: ['v*']", workflow)
        self.assertIn("--draft", workflow)
        self.assertIn("--verify-tag", workflow)
        self.assertNotIn("--clobber", workflow)
        self.assertIn("environment: release", workflow)
        self.assertIn("environment: release", runtime)
        # Every signing job waits for the full checks of the tagged commit.
        self.assertIn("  source-checks:\n    uses: ./.github/workflows/ci.yml\n  plan:\n"
                      "    needs: source-checks\n", workflow)
        self.assertNotIn("secrets: inherit", workflow)
        self.assertNotIn("advisories-only", workflow)
        self.assertNotIn("SIGNING_KEY", runtime.split("- name: Assemble the native ARM64 guest", 1)[1]
                         .split("- name: Sign the staged runtime manifest", 1)[0])

    def test_pinned_download_survives_a_short_outage(self):
        payload = b"pinned"
        expected = hashlib.sha256(payload).hexdigest()
        answer = lambda: MagicMock(__enter__=lambda s: MagicMock(url="https://x/y", read=io.BytesIO(payload).read),
                                   __exit__=lambda *a: False)
        with tempfile.TemporaryDirectory() as directory, patch.object(release.time, "sleep"):
            path = Path(directory) / "new/file"
            with patch.object(release.urllib.request, "urlopen", side_effect=[OSError(), OSError(), answer()]):
                release.fetch("https://x/y", path, expected)
            self.assertEqual(path.read_bytes(), payload)
            with patch.object(release.urllib.request, "urlopen", side_effect=OSError()) as opened:
                with self.assertRaisesRegex(ValueError, "pinned download failed"):
                    release.fetch("https://x/y", Path(directory) / "other", expected)
                self.assertEqual(opened.call_count, 5)
            self.assertFalse((Path(directory) / "other").exists())

    def test_source_checksum_follows_the_release_plan(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        runtime = (ROOT / ".github/workflows/runtime-build.yml").read_text()
        # The hosted reuse job has no release environment of its own.
        plan = workflow.split("  plan:\n", 1)[1].split("\n  runtime:", 1)[0]
        step = plan.split("id: plan\n", 1)[1].split("        run: |", 1)[0]
        for name in ("PORTWYN_RELEASE_INPUTS_SHA256", "PORTWYN_RELEASE_INPUTS_ON_RUNNER"):
            self.assertIn(name + ": ${{ vars." + name + " }}", step)
        self.assertIn('"source-sha256": os.environ["PORTWYN_RELEASE_INPUTS_SHA256"]', plan)
        self.assertIn("source-sha256: ${{ steps.plan.outputs.source-sha256 }}", plan)
        self.assertIn("source-sha256: ${{ needs.plan.outputs.source-sha256 }}", workflow)
        self.assertIn("PORTWYN_RELEASE_INPUTS_SHA256: ${{ inputs.source-sha256 }}", runtime)
        for name in ("reuse", "app"):
            job = workflow.split(f"\n  {name}:\n", 1)[1].split("\n  draft:", 1)[0].split("\n  app:", 1)[0]
            self.assertIn("PORTWYN_RELEASE_INPUTS_SHA256: ${{ needs.plan.outputs.source-sha256 }}", job)

    def test_only_release_jobs_reach_the_release_mac(self):
        import re
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = path.read_text()
            jobs, current = {}, None
            for line in text.split("\njobs:\n", 1)[1].splitlines():
                if re.fullmatch(r"  [A-Za-z0-9_-]+:", line):
                    current = jobs.setdefault(line.strip()[:-1], {})
                elif current is not None and line.startswith("    ") and not line.startswith("     "):
                    key, _, value = line.strip().partition(":")
                    current[key] = value.strip()
            for name, job in jobs.items():
                with self.subTest(workflow=path.name, job=name):
                    if "self-hosted" in job.get("runs-on", ""):
                        self.assertIn(path.name, {"release.yml", "runtime-build.yml"})
                        self.assertEqual("release", job.get("environment"))
                        self.assertIn("portwyn-release", job["runs-on"])
            if "self-hosted" in text:
                triggers = text.split("\njobs:\n", 1)[0]
                self.assertNotIn("pull_request", triggers)
                self.assertNotIn("issue", triggers)

class NotaryApiTests(unittest.TestCase):
    def test_api_key_notarization_preserves_profile_support_and_staples_only_acceptance(self):
        for accepted in (True, False):
            with self.subTest(accepted=accepted), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                artifact = root / "Portwyn.dmg"
                artifact.write_bytes(b"fixture")
                key = root / "AuthKey.p8"
                key.write_text("test-only")
                response = SimpleNamespace(stdout=json.dumps({"id": "submission", "status":
                    "Accepted" if accepted else "Invalid"}), stderr="", returncode=0)
                with patch.object(distribution, "signature", return_value="Authority=Developer ID Application: Fixture"), \
                     patch.object(distribution, "run", return_value=SimpleNamespace(stdout="{}", stderr="")) as commands, \
                     patch.object(distribution.subprocess, "run", return_value=response) as submit:
                    if accepted:
                        distribution.notarize(artifact, "", root / "evidence",
                            key=key, key_id="key-id", issuer="issuer")
                    else:
                        with self.assertRaises(ValueError):
                            distribution.notarize(artifact, "", root / "evidence",
                                key=key, key_id="key-id", issuer="issuer")
                    arguments = submit.call_args.args[0]
                    self.assertIn("--key", arguments)
                    self.assertIn("--key-id", arguments)
                    self.assertIn("--issuer", arguments)
                    self.assertNotIn("--keychain-profile", arguments)
                    stapled = any("staple" in list(call.args[0]) for call in commands.call_args_list)
                    self.assertEqual(stapled, accepted)


class PrivateSdkTests(unittest.TestCase):
    def test_runner_sdk_directory_is_verified_and_limited_to_the_release_mac(self):
        from tools.release import github_macos as macos
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            local = root / "sdk"
            local.mkdir()
            (local / "LICENSE-EA1844.txt").write_text("fixture")
            env = {"PORTWYN_MSC_SDK_DIR": str(local), "GITHUB_ENV": str(root / "env")}
            with patch.dict(os.environ, env, clear=False), \
                 patch.object(macos, "location", return_value=root / "work"), \
                 patch.object(macos.msc_sdk, "verify") as verify, \
                 patch.object(macos, "fetch") as fetch, \
                 patch.object(macos, "run", side_effect=lambda *a: shutil.copytree(a[-2], a[-1])):
                os.environ.pop("PORTWYN_RELEASE_RUNNER", None)
                with self.assertRaises(ValueError):
                    macos.sdk()
                verify.assert_not_called()
                os.environ["PORTWYN_RELEASE_RUNNER"] = "1"
                (root / "work").mkdir()
                macos.sdk()
                fetch.assert_not_called()
                self.assertEqual([Path(c.args[0]) for c in verify.call_args_list],
                                 [local, root / "work/portwyn-private-sdk"])
                self.assertTrue((root / "work/portwyn-private-sdk/LICENSE-EA1844.txt").is_file())
                self.assertIn("PORTWYN_KOSMICKRISP_MSC_SDK=", (root / "env").read_text())


if __name__ == "__main__":
    unittest.main()
