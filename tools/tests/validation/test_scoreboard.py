import unittest

from tools.validation import scoreboard


def runs(name, *values):
    return "".join(f"{name} {value}\n" for value in values)


class ScoreboardTests(unittest.TestCase):
    def result(self, before, after):
        lines, code = scoreboard.table(scoreboard.read(before), scoreboard.read(after))
        return [line.split(" | ")[-1].rstrip(" |") for line in lines[2:]], code

    def test_timed_rows(self):
        old = runs("warzone_s", 18.2, 18.4, 18.3)
        for new, want in ((("18.5", "18.7", "18.6"), "within noise"),    # 1.6%
                          (("18.3", "20.1", "20.0"), "within noise"),    # overlaps
                          (("19.4", "19.6", "19.5"), "WORSE"),
                          (("16.4", "16.6", "16.5"), "better"),
                          (("25", "25"), "too few runs")):
            with self.subTest(new):
                self.assertEqual(self.result(old, runs("warzone_s", *new)), ([want], {"WORSE": 1, "too few runs": 2}.get(want, 0)))

    def test_more_fps_is_better(self):
        self.assertEqual(self.result(runs("schedule1_fps", 60, 60.1, 60.2), runs("schedule1_fps", 66, 66, 66))[0],
                         ["better"])

    def test_probe_output(self):
        old = ("FAILED 64-bit inline: FAIL inline 1864 of 2000 wrong;END 1 ;\n"
               "pass 32-bit reuse: PASS reuse 0 of 2000 wrong;END 0 ;\n"
               "FAILED 64-bit spin: FAIL suspend ok 1 took 5012 ms\n"
               "FAILED twopin: twopin p50 16.8 p90 1 p99 2 max 3 us; twopin second p50 4500.1 p90 1 p99 2 max 3 us\n"
               "i686 [cost] INFO cost us per round of 1000 calls: nothing 1.0, protect 590.5, flush all 1.0\n")
        rows = scoreboard.read(old)
        self.assertEqual(rows, {"dyncode_failed": [1], "pause_failed": [1], "handoff_failed": [1],
                                "twopin_us": [4500.1], "protect32_us": [590.5]})
        self.assertEqual(self.result(old, old.replace("FAILED", "pass")),
                         (["too few runs", "too few runs", "better", "better", "better"], 2))
        self.assertEqual(self.result(old.replace("FAILED", "pass"), old)[1], 1)

    def test_one_failure_in_three_runs_is_worse(self):
        clean, once = runs("dyncode_failed", 0, 0, 0), runs("dyncode_failed", 0, 3, 0)
        self.assertEqual(self.result(clean, once), (["WORSE"], 1))
        self.assertEqual(self.result(once, clean), (["better"], 0))

    def test_a_row_of_only_one_log_fails(self):
        both, more = runs("dyncode_failed", 0), runs("dyncode_failed", 0) + runs("warzone_s", 18, 18, 18)
        for before, after in ((both, more), (more, both)):
            self.assertEqual(self.result(before, after), (["not compared", "same"], 2))

    def test_repeated_probe_runs_are_counted_one_by_one(self):
        one = "FAILED 64-bit inline: FAIL\npass 32-bit inline: PASS\npass 64-bit pool: OK\npass 32-bit fex-shared-code-race: END 0;\n"
        rows = scoreboard.read(one * 2 + one.replace("FAILED", "pass"))
        self.assertEqual(rows, {"dyncode_failed": [1, 1, 0], "alert_failed": [0, 0, 0], "fex_failed": [0, 0, 0]})
        self.assertEqual(self.result(one, one * 3), (["same", "same", "same"], 0))

    def test_a_probe_that_stopped_early_is_not_the_same(self):
        full = "pass 64-bit inline: PASS\npass 64-bit reuse: PASS\n"
        self.assertEqual(self.result(full, full.splitlines()[0]), (["modes missing"], 2))


if __name__ == "__main__":
    unittest.main()
