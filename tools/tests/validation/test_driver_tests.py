"""The driver test runner knows every listed program and reports each outcome."""
import argparse
from pathlib import Path
import re
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.validation import driver_tests
from tools.validation.run_all_tests import read_allowed


class DriverTests(unittest.TestCase):
    def test_every_listed_program_is_known(self):
        listed = {name.removeprefix("tools/tests/") for name in
                  read_allowed(ROOT / "tools/validation/allowed_tests.txt").scripts}
        known = driver_tests.PROGRAMS.keys() | driver_tests.ELSEWHERE.keys()
        self.assertEqual({name for name in known if "/test_" in name}, listed)
        for name in known:
            self.assertTrue((ROOT / "tools/tests" / name).is_file(), name)

    def test_every_name_has_a_value(self):
        for program, lines in driver_tests.PROGRAMS.items():
            for name in re.findall(r"\{(\w+)\}", " ".join(lines)):
                self.assertTrue(name == "out" or hasattr(driver_tests.Inputs, f"make_{name}"), (program, name))

    def test_outcomes(self):
        cases = {"good": ("print('fine')", "ok"),
                 "bad": ("raise SystemExit('ValueError: wrong pixel')", "FAILED (1)"),
                 "slow": ("import time; time.sleep(60)", "TIMED OUT"),
                 "missing": ("", "not run"), "fixture": ("", "FAILED (fixture)")}
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "tools/tests").mkdir(parents=True)
            (root / "logs").mkdir()
            for name, (code, _) in cases.items():
                (root / f"tools/tests/{name}.py").write_text(code)
            programs = {f"{name}.py": [""] for name in cases}
            programs["missing.py"], programs["fixture.py"] = ["{old_driver}"], ["{idle}"]
            args = argparse.Namespace(old_driver=None, driver=root / "none")
            inputs = driver_tests.Inputs(root, args, root, 5)
            with patch.object(driver_tests, "PROGRAMS", programs):
                rows = {name: driver_tests.run(f"{name}.py", inputs, 5) for name in cases}
        self.assertEqual({name: row.state for name, row in rows.items()},
                         {name: state for name, (_, state) in cases.items()})
        self.assertEqual(driver_tests.last_words(rows["bad"]), "ValueError: wrong pixel")
        self.assertIn("--old-driver", driver_tests.last_words(rows["missing"]))


if __name__ == "__main__":
    unittest.main()
