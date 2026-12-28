"""Per-consumer media gate runs join into one report and cannot pass by omission."""
import json
from pathlib import Path
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.media.media_gate_merge import merge


def run(output: Path, consumer: str, rows, files=("trace",)):
    directory = output / (".run-" + consumer)
    evidence = directory / consumer.partition("@")[0]
    evidence.mkdir(parents=True)
    for name in files:
        (evidence / name).write_text("evidence\n")
    (directory / "results.json").write_text(json.dumps(rows))


class MediaGateMergeTests(unittest.TestCase):
    def test_reports_join_in_the_single_run_layout(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            run(output, "mf", [dict(consumer="mf", passed=True)])
            run(output, "linux-ffmpeg", [dict(consumer="linux-ffmpeg", passed=True),
                                         dict(consumer="scout-libav-inventory", passed=True)])
            rows = merge(output, ["mf", "linux-ffmpeg"])
            self.assertEqual([row["consumer"] for row in rows], ["mf", "linux-ffmpeg", "scout-libav-inventory"])
            self.assertEqual(json.loads((output / "results.json").read_text()), rows)
            self.assertTrue((output / "mf/trace").is_file())
            self.assertFalse(any(output.glob(".run-*")))

    def test_both_halves_of_a_consumer_are_needed(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            for arch in ("x86_64", "i686"):
                run(output, "mf@" + arch, [dict(consumer="mf", arch=arch, passed=True)])
            merge(output, ["mf@x86_64", "mf@i686"])
            self.assertTrue((output / "mf-i686/trace").is_file())
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            run(output, "mf@i686", [dict(consumer="mf", arch="x86_64", passed=True)])
            with self.assertRaisesRegex(SystemExit, "mf@i686: report lacks its own row"):
                merge(output, ["mf@i686"])

    def test_a_missing_or_failed_consumer_fails_the_gate(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            run(output, "mf", [dict(consumer="mf", passed=True)])
            with self.assertRaisesRegex(SystemExit, "xact: no report"):
                merge(output, ["mf", "xact"])
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            run(output, "mf", [dict(consumer="mf", passed=False, exit="timeout")])
            with self.assertRaisesRegex(SystemExit, "mf: failed"):
                merge(output, ["mf"])
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            run(output, "mf", [dict(consumer="directshow", passed=True)])
            with self.assertRaisesRegex(SystemExit, "mf: report lacks its own row"):
                merge(output, ["mf"])


if __name__ == "__main__":
    unittest.main()
