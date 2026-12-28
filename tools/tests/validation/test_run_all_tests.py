import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from tools.validation import run_all_tests as runner

CASE = "import unittest\nclass T(unittest.TestCase):\n"


class RunAllTests(unittest.TestCase):
    def suite(self, files, allowed="", *options, environment=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "tools/tests/a").mkdir(parents=True)
            for name, body in files.items():
                (root / "tools/tests/a" / name).write_text(body)
            (root / "allowed").write_text(allowed)
            result = subprocess.run([sys.executable, runner.__file__, "--root", directory, "--allowed",
                                     str(root / "allowed"), *options], capture_output=True, text=True, env=environment)
            return result.returncode, result.stdout + result.stderr

    def test_a_passing_file_passes(self):
        code, text = self.suite({"test_a.py": CASE + "  def test_x(self): pass\n"})
        self.assertEqual((code, "1 files, 1 tests" in text), (0, True), text)

    def test_every_way_to_pass_empty_fails(self):
        skip = CASE + "  @unittest.skip('why')\n  def test_x(self): pass\n"
        for body, allowed, want in (
            (CASE + "  def test_x(self): self.fail()\n", "", "FAILED"),
            ("print('a script')\n", "", "not listed as a script"),
            (CASE + "  def helper(self): pass\n", "", "NO TESTS RAN"),
            (skip, "", "SKIPPED 1, listed 0"),
            (CASE + "  def test_x(self): pass\n", "skip tools.tests.a.test_a 1 # why\n", "SKIPPED 0, listed 1"),
        ):
            with self.subTest(want=want):
                code, text = self.suite({"test_a.py": body}, allowed)
                self.assertEqual(code, 1, text)
                self.assertIn(want, text)
        self.assertEqual(self.suite({})[0], 1)

    def test_time_limit_ends_the_process_group(self):
        body = "import subprocess\n" + CASE + "  def test_x(self): subprocess.run(['sleep', '30'])\n"
        code, text = self.suite({"test_a.py": body}, "", "--timeout", "1")
        self.assertEqual(code, 1)
        self.assertIn("TIMED OUT", text)

    def test_a_listed_slow_file_gets_its_own_limit(self):
        body = "import time\n" + CASE + "  def test_x(self): time.sleep(2)\n"
        files = {"test_a.py": body, "test_b.py": body}
        code, text = self.suite(files, "slow tools.tests.a.test_a 60 # why\n", "--timeout", "1")
        self.assertEqual(code, 1)
        self.assertEqual([line for line in text.splitlines() if "TIMED OUT" in line], ["TIMED OUT: tools.tests.a.test_b"])

    def test_skipped_files_are_named(self):
        skip = CASE + "  @unittest.skip('no Linux')\n  def test_x(self): pass\n  def test_y(self): pass\n"
        code, text = self.suite({"test_a.py": skip, "test_b.py": skip},
                                "skip tools.tests.a.test_a 1 # why\nneeds-cache tools.tests.a.test_b\n", "--without-cache")
        self.assertEqual(code, 0, text)
        self.assertIn("skipped 1 of 2: tools.tests.a.test_a: no Linux\n", text)
        self.assertIn("left out, needs .cache: tools.tests.a.test_b\n", text)

    def test_listed_exceptions(self):
        skip = CASE + "  @unittest.skip('why')\n  def test_x(self): pass\n"
        self.assertEqual(self.suite({"test_a.py": skip}, "skip tools.tests.a.test_a 0-1 # why\n")[0], 0)
        self.assertEqual(self.suite({"test_a.py": skip}, "needs-cache tools.tests.a.test_a\n", "--without-cache")[0], 0)
        with self.assertRaisesRegex(ValueError, "allowed:1"):
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "allowed"
                path.write_text("skip tools.tests.a.test_a 1\n")  # no reason
                runner.read_allowed(path)

    def test_none_or_all_is_not_a_range(self):
        body = CASE + "".join(f"  @unittest.skipIf({n} < 2, 'why')\n  def test_{n}(self): pass\n" for n in range(3))
        for counts, code in (("0,3", 1), ("0-3", 0), ("0,2", 0)):
            with self.subTest(counts):
                self.assertEqual(self.suite({"test_a.py": body}, f"skip tools.tests.a.test_a {counts} # why\n")[0], code)

    def test_a_container_test_must_not_skip_when_its_image_exists(self):
        skip = CASE + "  @unittest.skip('no container')\n  def test_x(self): pass\n"
        allowed = "container tools.tests.a.test_a guest:1 # why\nskip tools.tests.a.test_a 1 # why\n"
        with tempfile.TemporaryDirectory() as directory:
            docker = Path(directory) / "docker"
            environment = dict(os.environ, PATH=directory + os.pathsep + os.environ["PATH"])
            for image, output, code in ((1, "", 0), (0, "Ran 1 test in 0s\n\nOK", 0),
                                        (0, "Ran 1 test in 0s\n\nOK (skipped=1)", 1)):
                with self.subTest(image=image, output=output):
                    docker.write_text(f'#!/bin/sh\ntest "$1" = image && exit {image}\necho "{output}"\n')
                    docker.chmod(0o755)
                    self.assertEqual(self.suite({"test_a.py": skip}, allowed, environment=environment)[0], code)

    def test_rust_log(self):
        allowed = runner.Allowed(rust_ignored=2)
        good = "test result: ok. 5 passed; 0 failed; 2 ignored; 0 measured\n"
        self.assertEqual(runner.rust_problems(good, 0, allowed), [])
        self.assertTrue(runner.rust_problems("", 0, allowed))
        self.assertTrue(runner.rust_problems(good, 101, allowed))
        self.assertTrue(runner.rust_problems(good.replace("2 ig", "3 ig"), 0, allowed))


if __name__ == "__main__":
    unittest.main()
