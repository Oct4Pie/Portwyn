"""Read CTS QPA results without treating empty or interrupted suites as passes."""
from collections import Counter
import json
from pathlib import Path
import re
import xml.etree.ElementTree as ET


def summarize_qpa(text: str) -> dict:
    cases = []
    errors = []
    for block in re.findall(r"#beginTestCaseResult[^\n]*\n(.*?)#endTestCaseResult", text, re.S):
        try:
            result = ET.fromstring(block.strip())
            status = result.find("Result")
            if result.tag != "TestCaseResult" or status is None:
                raise ValueError("missing test result")
            cases.append({"case": result.attrib["CasePath"], "status": status.attrib["StatusCode"]})
        except (ET.ParseError, KeyError, ValueError) as error:
            errors.append(str(error))
    started = len(re.findall(r"^#beginTestCaseResult\s", text, re.M))
    ended = len(re.findall(r"^#endTestCaseResult\s*$", text, re.M))
    complete = "#endSession" in text and started == ended == len(cases) and not errors
    counts = dict(Counter(case["status"] for case in cases))
    return {"complete": complete, "cases": cases, "counts": counts, "errors": errors,
            "passed": complete and bool(cases) and all(case["status"] == "Pass" for case in cases)}


def read_baseline(path: Path) -> dict[str, str]:
    """Statuses of an earlier run, from the results.json of a CTS runner."""
    value = json.loads(path.read_text())
    rows = [case for group in (value if isinstance(value, list) else [value]) for case in group["cases"]]
    if not rows:
        raise ValueError(f"{path}: the baseline has no cases")
    return {row["case"]: row["status"] for row in rows}


def unexpected(results: dict[str, str], baseline: dict[str, str]) -> dict[str, str]:
    """Cases that neither pass nor end as they did in the baseline.

    A case the baseline passed must not become unsupported either.
    """
    return {case: status for case, status in sorted(results.items())
            if status != "Pass" and status != baseline.get(case)
            and (status != "NotSupported" or case in baseline)}


def nothing_passed(results: dict[str, str]) -> bool:
    """A driver that supports none of the cases proves nothing."""
    return "Pass" not in results.values()
