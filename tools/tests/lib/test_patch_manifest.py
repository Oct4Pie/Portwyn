import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import re
import subprocess
import tempfile
import unittest

from tools.lib import patch_identity
from tools.lib import patch_manifest as manifest
from tools.tests.lib.own_repository import own_repository

ROOT = manifest.ROOT
ASSIGNMENT = re.compile(r"^(\w+)=")


def scripts():
    return sorted({use["builder"] for data in manifest.load().values()
                   for patch in data.get("patch", []) for use in patch.get("use", [])
                   if manifest.declares(use)})


def script_path(name):
    return manifest.builder_path(name)


class Repository(unittest.TestCase):
    def test_no_patch_only_deletes(self):
        # Builders take off what `git apply --reverse --check` accepts. On a clean
        # checkout it accepts a patch that only deletes lines an earlier one added.
        only = [str(path.relative_to(ROOT)) for path in sorted(ROOT.glob("patches/**/*.patch"))
                if not re.search(r"^\+(?!\+\+ )\s*\S", path.read_text(errors="replace"), re.MULTILINE)]
        self.assertEqual(only, [])

    def test_source_archive_inside_another_checkout_uses_its_own_files(self):
        own_repository(self)
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run(['git', 'init', '-q', folder], check=True)
            root = Path(folder) / 'extracted'
            patch = root / 'patches/example/0001-test.patch'
            patch.parent.mkdir(parents=True)
            patch.touch()
            self.assertEqual(manifest.patch_files(root), {'example': [patch.name]})

    def test_check_passes(self):
        self.assertEqual(manifest.check(), [])

    def test_no_patch_has_a_wrong_line_count(self):
        files = subprocess.run(["git", "-C", str(ROOT), "ls-files", "-z", "--", "*.patch"],
                               check=True, capture_output=True).stdout.decode().split("\0")
        self.assertEqual([], [f for f in files if f and manifest.miscounted_hunks((ROOT / f).read_bytes())])

    def test_cut_short_patch_is_found(self):
        whole = b"--- a/x\n+++ b/x\n@@ -1,3 +1,4 @@\n a\n+b\n c\n d\n"
        self.assertEqual(manifest.miscounted_hunks(whole), [])
        self.assertEqual(manifest.miscounted_hunks(whole.removesuffix(b" d\n")), [(3, "hunk is cut short")])

    def test_changes_after_a_full_hunk_are_found(self):
        whole = b"--- a/x\n+++ b/x\n@@ -1,3 +1,4 @@\n a\n+b\n c\n d\n"
        for extra, bad in ((b"+e\n", True), (b"-e\n", True), (b" e\n", False), (b"-- \n2.50\n", False),
                           (b"--- a/y\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n", False), (b"diff --git a/y b/y\n", False)):
            with self.subTest(extra=extra):
                self.assertEqual(bool(manifest.miscounted_hunks(whole + extra)), bad)

    def test_every_patch_file_is_listed_once(self):
        listed = [f"{project}/{patch['file']}" for project, data in manifest.load().items()
                  for patch in data["patch"]]
        files = [f"{project}/{name}" for project, names in manifest.patch_files().items() for name in names]
        self.assertEqual(sorted(listed), sorted(files))

    def test_emit_matches_the_scripts(self):
        for name in scripts():
            text = script_path(name).read_text()
            emitted = manifest.emit(name)
            if manifest.EMIT.search(text):
                # Switched: the script names no patch file and pins no identity itself.
                self.assertNotRegex(text, r"patches/[A-Za-z0-9_./-]+\.patch", name)
                for line in emitted.splitlines():
                    match = ASSIGNMENT.match(line)
                    if match:
                        self.assertNotRegex(text, rf"(?m)^\s*{match[1]}=[\"']", (name, match[1]))
                        self.assertNotRegex(text, rf"(?m)^\s*{match[1]}=[0-9a-f]{{64}}", (name, match[1]))
            else:
                lines = {line.strip() for line in text.splitlines()}
                for line in emitted.splitlines():
                    if not line.startswith("#"):
                        self.assertIn(line, lines, name)

    def test_emitted_shell_names_the_pinned_files(self):
        for name in scripts():
            values = {}
            for path, patch, use in manifest.uses(name):
                values.update({use[k]: str(ROOT / path) for k in ("var",) if k in use})
                values.update({use[k]: Path(path).name for k in ("name_var",) if k in use})
                values.update({use[k]: patch["digest"] for k in ("sha_var",) if k in use})
            names = sorted(values)
            shell = manifest.emit(name) + "".join(f'printf "%s\\n" "${v}"\n' for v in names)
            output = subprocess.run(["sh", "-euc", shell], env={"project_dir": str(ROOT)},
                                    capture_output=True, text=True, check=True).stdout.splitlines()
            self.assertEqual(output, [values[v] for v in names], name)
            for path, patch, use in manifest.uses(name):
                self.assertEqual(patch_identity.sha256(ROOT / path), patch["digest"], path)

    def test_records_list_name_and_identity(self):
        text = manifest.emit("build-venus-host")
        record = re.search(r"^hardening_patches='\n(.*?)'$", text, re.S | re.M)[1].splitlines()
        self.assertIn("0055-reject-invalid-import-without-context-loss.patch|"
                      + patch_identity.sha256(ROOT / "patches/virglrenderer/0055-reject-invalid-import-without-context-loss.patch"),
                      record)

    def test_lists_name_paths_in_order(self):
        text = manifest.emit("build-moltenvk-host")
        paths = re.search(r'^steamac_patch_files="\n(.*?)"$', text, re.S | re.M)[1].splitlines()
        self.assertEqual(paths[0], "$project_dir/patches/moltenvk/0039-upstream-query-availability-range.patch")
        self.assertEqual(paths[-1], "$project_dir/patches/moltenvk/0082-geometry-outputs-and-functions.patch")

    def test_kosmickrisp_classes_are_emitted(self):
        text = manifest.emit("build-kosmickrisp-host")
        self.assertIn("# codegen-class: patches/kosmickrisp/0225-upstream-queue-finish-barrier.patch diagnostic", text)
        self.assertIn("# codegen-class: patches/kosmickrisp/0001-mtlbuffer-import-export.patch codegen", text)


class Synthetic(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        (self.root / "scripts").mkdir()
        (self.root / "scripts/build-demo").write_text("#!/bin/sh\n")
        (self.root / "patches/demo/candidates").mkdir(parents=True)
        (self.root / "patches/demo/0001-a.patch").write_text("Subject: a\n\ndiff --git a/x b/x\n+a\n")
        (self.root / "patches/demo/candidates/b.patch").write_text("diff --git a/y b/y\n+b\n")
        digest = patch_identity.sha256(self.root / "patches/demo/0001-a.patch")
        (self.root / "patches/demo.toml").write_text(
            manifest.HEADER + 'project = "demo"\n'
            + manifest.render({"file": "0001-a.patch", "digest": digest, "state": "applied",
                               "use": [{"builder": "build-demo", "var": "a_patch", "sha_var": "a_patch_sha256",
                                        "order": 1}]})
            + manifest.render({"file": "candidates/b.patch", "state": "candidate",
                               "digest": patch_identity.sha256(self.root / "patches/demo/candidates/b.patch")}))

    def test_clean_tree_passes_and_emits(self):
        self.assertEqual(manifest.check(self.root), [])
        self.assertEqual(manifest.emit("build-demo", self.root),
                         f'a_patch="$project_dir/patches/demo/0001-a.patch"\n'
                         f'a_patch_sha256={patch_identity.sha256(self.root / "patches/demo/0001-a.patch")}\n')

    def test_header_edit_keeps_identity(self):
        path = self.root / "patches/demo/0001-a.patch"
        path.write_text(path.read_text().replace("Subject: a", "Subject: a, reworded"))
        self.assertEqual(manifest.check(self.root), [])

    def test_unlisted_missing_and_changed_files_fail(self):
        (self.root / "patches/demo/0002-new.patch").write_text("diff --git a/z b/z\n+z\n")
        self.assertIn("patches/demo/0002-new.patch: not listed", manifest.check(self.root))
        (self.root / "patches/demo/0002-new.patch").unlink()
        path = self.root / "patches/demo/0001-a.patch"
        path.write_text(path.read_text() + "+changed\n")
        self.assertIn("patches/demo/0001-a.patch: identity changed", manifest.check(self.root))
        path.unlink()
        self.assertRegex(manifest.check(self.root)[0], "listed but missing: 0001-a.patch")

    def test_generate_adds_new_files_as_candidates(self):
        (self.root / "patches/demo/0002-new.patch").write_text("diff --git a/z b/z\n+z\n")
        text = manifest.generate(self.root)["demo"]
        self.assertIn('file = "0002-new.patch"\ndigest = "', text)
        self.assertIn('state = "candidate"', text.split('0002-new.patch', 1)[1])

    def test_unused_patch_must_be_candidate(self):
        path = self.root / "patches/demo.toml"
        path.write_text(path.read_text().replace('state = "candidate"', 'state = "applied"'))
        self.assertRegex(manifest.check(self.root)[0], "must be a candidate")

    def test_expand_replaces_the_emit_line(self):
        script = self.root / "scripts/build-demo"
        script.write_text('#!/bin/sh\npatch_declarations=$(python3 "$project_dir/tools/lib/patch_manifest.py" '
                          'emit build-demo)\neval "$patch_declarations"\necho "$a_patch"\n')
        expanded = manifest.expand(script, self.root)
        self.assertIn('\na_patch="$project_dir/patches/demo/0001-a.patch"\na_patch_sha256=', expanded)
        self.assertNotIn("patch_manifest.py", expanded)
        self.assertIn('\neval "$patch_declarations"\necho', expanded)


if __name__ == "__main__":
    unittest.main()
