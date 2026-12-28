"""scripts/lib/patched-source must tell a builder's patches from someone's edits."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from tools.tests.lib.own_repository import own_repository

ROOT = Path(__file__).resolve().parents[3]


class PatchedSource(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.source = self.root / "up stream"
        self.source.mkdir()
        self.git("init", "-q")
        (self.source / "a.c").write_text("one\n")
        self.git("add", "a.c")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base")
        self.revision = self.git("rev-parse", "HEAD")

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.source), *args], text=True).strip()

    def shell(self, command, default=None):
        return subprocess.run(
            ["sh", "-euc", f'. "$0/scripts/lib/patched-source"; {command}', str(ROOT),
             str(self.source), self.revision, str(default or self.source)],
            capture_output=True, text=True)

    def prepare(self, default=None):
        return self.shell('prepare_patched_source "$1" "$2" "$3"', default)

    def patch(self):
        (self.source / "a.c").write_text("two\n")
        (self.source / "new.h").write_text("new\n")
        self.git("add", "-N", "new.h")
        (self.source / "build-portwyn").mkdir(exist_ok=True)
        (self.source / "build-portwyn/out").write_text("object\n")

    def test_recorded_series_is_undone(self):
        self.patch()
        self.assertEqual(self.shell('record_patched_source "$1"').returncode, 0)
        self.assertEqual(self.prepare().returncode, 0)
        self.assertEqual((self.source / "a.c").read_text(), "one\n")
        self.assertFalse((self.source / "new.h").exists())
        self.assertTrue((self.source / "build-portwyn/out").exists())

    def test_named_folder_with_edits_is_refused_unchanged(self):
        self.patch()
        self.shell('record_patched_source "$1"')
        (self.source / "a.c").write_text("mine\n")
        self.assertEqual(self.prepare(default="elsewhere").returncode, 1)
        self.assertEqual((self.source / "a.c").read_text(), "mine\n")

    def test_default_folder_with_edits_is_kept_aside(self):
        self.patch()
        result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.source / "a.c").read_text(), "one\n")
        [kept] = self.root.glob("up stream.previous.*/source/a.c")
        self.assertEqual(kept.read_text(), "two\n")

    def test_a_folder_left_half_patched_is_set_aside(self):
        self.assertEqual(self.prepare(default="elsewhere").returncode, 0)
        (self.source / "a.c").write_text("two\n")  # killed here
        result = self.prepare(default="elsewhere")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.source / "a.c").read_text(), "one\n")
        [kept] = self.root.glob("up stream.previous.*/source/a.c")
        self.assertEqual(kept.read_text(), "two\n")
        self.patch()
        self.shell('record_patched_source "$1"')
        (self.source / "a.c").write_text("mine\n")
        self.assertEqual(self.prepare(default="elsewhere").returncode, 1)


if __name__ == "__main__":
    unittest.main()
