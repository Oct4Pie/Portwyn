"""tools/build/leftovers.py: the next build clears what a killed one left, and nothing else."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

from tools.build import leftovers
from tools.tests.lib.own_repository import own_repository

ROOT = Path(__file__).resolve().parents[3]


def git(repo, *command):
    return subprocess.check_output(["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@t",
                                    "-c", "protocol.file.allow=always", *command], text=True)


class Leftovers(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.cache = self.root / "build"
        self.cache.mkdir()
        (self.cache / "build.lock").touch()
        self.journal = leftovers.journal(self.cache)
        self.clear()
        patch = mock.patch.dict(os.environ, PORTWYN_BUILD_JOURNAL=str(self.journal))
        patch.start()
        self.addCleanup(patch.stop)

    def clear(self, cache=None):
        leftovers.clear(cache or self.cache, "0123abcd")

    def make(self, *arguments):
        return Path(subprocess.check_output([ROOT / "tools/build/shims/mktemp", *arguments], text=True).strip())

    def checkout(self):
        """Like Proton: a checkout with Wine as a submodule."""
        for name in ("wine", "proton"):
            repo = self.cache / "upstream" / name
            repo.mkdir(parents=True)
            git(repo, "init", "-q")
            (repo / "a.c").write_text("one\n")
            git(repo, "add", "-A")
            if name == "proton":
                git(repo, "submodule", "--quiet", "add", str(repo.parent / "wine"), "wine")
            git(repo, "commit", "-qm", "base")
        (repo / "download").write_text("kept\n")
        return repo

    def status(self, repo):
        return git(repo, "status", "--porcelain", "--ignore-submodules=none")

    def test_a_half_patched_checkout_is_put_back(self):
        source = self.checkout()
        leftovers.begin(source)
        (source / "wine/a.c").write_text("half a pat")
        (source / "wine/new.h").write_text("new\n")
        (source / ".git/modules/wine/index.lock").touch()
        self.assertEqual(leftovers.left(self.cache), [str(source)])
        self.clear()
        self.assertEqual(self.status(source), "?? download\n")
        self.assertEqual((source / "wine/a.c").read_text(), "one\n")
        [kept] = source.parent.glob("proton.interrupted-*")
        self.assertIn("+half a pat", (kept / "wine/changes.patch").read_text())
        self.assertEqual((kept / "wine/new.h").read_text(), "new\n")
        self.assertEqual(leftovers.left(self.cache), [])

    def test_a_builder_killed_while_patching_starts_again(self):
        source = self.checkout()
        for name in ("scripts/lib/build-lock", "tools/build/build_lock.py", "tools/build/leftovers.py", "tools/build/shims/mktemp",
                     "tools/build/shims/docker"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.root / name)
        builder = self.root / "builder"
        builder.write_text(f"""set -eu
project_dir={self.root}; . "$project_dir/scripts/lib/build-lock"
test -z "$(git -C {source} status --porcelain --untracked-files=no --ignore-submodules=none)" || exit 3
patching begin {source}
echo half > {source}/wine/a.c
test "$1" = second || kill -9 $$
git -C {source}/wine checkout -q a.c
patching end {source}
""")
        environment = {name: value for name, value in os.environ.items() if not name.startswith("PORTWYN_BUILD_")}
        self.assertEqual(subprocess.run(["sh", builder, "first"], env=environment).returncode, -9)
        self.assertEqual((source / "wine/a.c").read_text(), "half\n")
        self.assertEqual(subprocess.run(["sh", builder, "second"], env=environment).returncode, 0)
        self.assertFalse(leftovers.marker(source).exists())

    def test_edits_no_build_was_patching_over_stay(self):
        source = self.checkout()
        leftovers.begin(source)
        leftovers.end(source)
        (source / "wine/a.c").write_text("mine\n")
        self.clear()
        self.assertEqual((source / "wine/a.c").read_text(), "mine\n")

    def test_an_unfinished_reversal_stays_marked(self):
        source = self.checkout()
        leftovers.begin(source)
        (source / "wine/a.c").write_text("two\n")
        leftovers.end(source)
        self.clear()
        self.assertEqual((source / "wine/a.c").read_text(), "one\n")

    def test_temporary_paths_of_builders_are_removed(self):
        make = self.make
        stage = make("-d", f"{self.cache}/.stage-root.XXXXXX")
        (stage / "locked").mkdir()
        (stage / "locked/file").touch()
        (stage / "locked").chmod(0o500)
        archive, evidence = make("/tmp/portwyn-test.XXXXXX"), make("-d", f"{self.cache}/media-regression.XXXXXX")
        aside, other = make("-d", f"{self.cache}/source.previous.XXXXXX"), self.cache / ".stage-root.other"
        other.mkdir()
        self.clear()
        self.assertEqual([path.exists() for path in (stage, archive, evidence, aside, other)], [False, False, True, True, True])
        self.assertEqual(self.journal.read_text(), leftovers.header(self.cache, "0123abcd"))

    def test_a_copied_cache_leaves_the_original_alone(self):
        source, stage = self.checkout(), self.make("-d", f"{self.cache}/.stage-root.XXXXXX")
        leftovers.begin(source)
        (source / "wine/a.c").write_text("patched\n")
        copy = self.root / "copy"
        shutil.copytree(self.cache, copy, symlinks=True)
        self.clear(copy)
        self.assertTrue(stage.exists())
        self.assertEqual((source / "wine/a.c").read_text(), "patched\n")
        self.assertTrue(leftovers.marker(source).exists())
        self.assertEqual((copy / "upstream/proton/wine/a.c").read_text(), "one\n")

    def test_folders_linked_from_another_cache_are_left_alone(self):
        source = self.checkout()
        leftovers.begin(source)
        (source / "wine/a.c").write_text("patched\n")
        (self.cache / "build/neptune-arm64ec.lock").mkdir(parents=True)
        lane = self.root / "lane"
        lane.mkdir()
        (lane / "build.lock").touch()
        for name in ("upstream", "build"):
            (lane / name).symlink_to(self.cache / name)
        self.clear(lane)
        self.assertEqual((source / "wine/a.c").read_text(), "patched\n")
        self.assertTrue((self.cache / "build/neptune-arm64ec.lock").exists())

    def test_lines_that_are_cut_or_name_other_folders_are_ignored(self):
        runtime, outside = self.cache / "runtime", self.root / "work.abcdef"
        names = [runtime, outside, runtime / "proton.ABCDEF"]
        for path in names:
            path.mkdir()
        with self.journal.open("a") as stream:
            stream.write(f"temporary\t{runtime}\ntemporary\t{outside}\ntemporary\t{runtime}/../../work.abcdef\n"
                         f"temporary\t{runtime}/proton.ABCDEF")
        with mock.patch.object(leftovers.tempfile, "gettempdir", return_value="/tmp"):
            self.clear()
        self.assertEqual([path.exists() for path in names], [True] * 3)

    def test_a_journal_that_cannot_be_read_does_not_stop_a_build(self):
        for name in ("scripts/lib/build-lock", "tools/build/build_lock.py", "tools/build/leftovers.py"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.root / name)
        environment = {name: value for name, value in os.environ.items() if not name.startswith("PORTWYN_BUILD_")}
        command = ["sh", "-euc", f'project_dir={self.root}; . "$project_dir/scripts/lib/build-lock"; echo built']
        self.journal.write_bytes(self.journal.read_bytes() + b"temporary\t/tmp/\xff\xfe.abcdef\n\xff\n")
        for damage in (lambda: None, lambda: (self.journal.unlink(), self.journal.mkdir())):
            damage()
            result = subprocess.run(command, env=environment, capture_output=True, text=True)
            self.assertEqual((result.returncode, result.stdout), (0, "built\n"), result.stderr)
        self.assertIn("the build goes on", result.stderr)

    def test_containers_of_the_killed_build_are_stopped(self):
        docker = self.root / "docker"
        docker.write_text("""#!/bin/sh
echo "$@" >> "${0%/*}/calls"
case $1 in ps) echo aaa ;; esac
""")
        docker.chmod(0o755)
        shims = ROOT / "tools/build/shims"
        with mock.patch.dict(os.environ, PATH=f"{shims}:{self.root}:{os.environ['PATH']}", PORTWYN_BUILD_LOCK="0123abcd"):
            subprocess.run(["docker", "run", "--rm", "image name"], check=True)
            self.clear()
        self.assertEqual((self.root / "calls").read_text(), "run --label portwyn.build=0123abcd --rm image name\n"
                         "ps -q --filter label=portwyn.build=0123abcd\nstop -t 10 aaa\n")

    def test_lock_folders_of_running_builders_stay(self):
        lock = self.cache / "build/neptune-arm64ec.lock"
        lock.mkdir(parents=True)
        builder = self.root / "build-neptune-guest"
        builder.write_text("sleep 60; :\n")
        running = subprocess.Popen(["sh", builder])
        self.clear()
        self.assertTrue(lock.exists())
        running.kill()
        running.wait()
        self.clear()
        self.assertFalse(lock.exists())


if __name__ == "__main__":
    unittest.main()
