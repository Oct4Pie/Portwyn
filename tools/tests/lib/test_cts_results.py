import unittest
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.cts_results import nothing_passed, summarize_qpa


def qpa(status="Pass"):
    return ('#beginSession\n#beginTestCaseResult KHR-GL45.example\n'
            '<?xml version="1.0"?>\n<TestCaseResult CasePath="KHR-GL45.example">'
            f'<Result StatusCode="{status}">details</Result></TestCaseResult>\n'
            '#endTestCaseResult\n#endSession\n')


class CtsResultsTests(unittest.TestCase):
    def test_pass(self):
        self.assertTrue(summarize_qpa(qpa())["passed"])

    def test_empty_skip_failure_and_interruption_do_not_pass(self):
        for value in ("#endSession", qpa("NotSupported"), qpa("Fail"),
                      qpa().replace("#endSession", ""), qpa().replace("#endTestCaseResult", "")):
            with self.subTest(value=value):
                self.assertFalse(summarize_qpa(value)["passed"])

    def test_a_run_of_unsupported_cases_proves_nothing(self):
        self.assertTrue(nothing_passed({}))
        self.assertTrue(nothing_passed({"a": "NotSupported"}))
        self.assertFalse(nothing_passed({"a": "NotSupported", "b": "Pass"}))
