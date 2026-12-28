import csv
import json
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.tests.probes.queue import queue_shapes as q


class QueueShapesTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.samples = []
        self.rows = [
            (
                "api block pass scenario trial calls rounds lists submits waits "
                "record_us submit_us wait_us total_us"
            ).split()
        ]
        for block, scenario in enumerate(q.planned("vk-pack")):
            for i in range(2):
                k = block * 2 + i
                self.samples.append([k, {"7": ["shapes-vk-pack", 5, 30 * k, 10 * k]}])
                self.rows.append(
                    [
                        "vulkan",
                        block,
                        block // 8,
                        scenario,
                        k + 41,
                        *q.matrix("vk-pack")[scenario],
                        2,
                        3,
                        5 + i,
                        10 + i,
                    ]
                )

    def summarize(self):
        (self.root / "counters.json").write_text(
            json.dumps(dict(route="vk-pack", samples=self.samples))
        )
        with (self.root / "output.csv").open("w", newline="") as f:
            csv.writer(f).writerows(self.rows)
        return list(q.summarize(self.root, 2))

    def test_medians_and_counter_units(self):
        summary = self.summarize()
        self.assertEqual(len(summary), 8)
        row = summary[-1]
        self.assertEqual(row["scenario"], "draw-fused")
        self.assertEqual((row["median_us"], row["p99_us"], row["trials"]), (10.5, 11, 6))
        self.assertEqual((row["cpu_us"], row["gpu_us"]), (15, 5))

    def test_invalid_timing_or_work(self):
        for field, value in [(3, "draw-inline"), (4, 42), (7, 32), (8, 32), (10, "nan"), (13, 11)]:
            old, self.rows[1][field] = self.rows[1][field], value
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.summarize()
            self.rows[1][field] = old

    def test_missing_or_extra_trials(self):
        self.rows.append(self.rows[-1])
        with self.assertRaises(ValueError):
            self.summarize()
        del self.rows[-2:]
        with self.assertRaises(ValueError):
            self.summarize()

    def test_counter_reset(self):
        self.samples[3][1]["7"][3] = 1
        with self.assertRaises(ValueError):
            self.summarize()

    def test_process_change(self):
        self.samples[1][1]["8"] = self.samples[1][1].pop("7")
        with self.assertRaises(ValueError):
            self.summarize()

    def test_extended_work_requires_matched_counters(self):
        self.assertNotIn("minst", self.summarize()[0])
        with self.assertRaisesRegex(ValueError, "missing work"):
            list(q.summarize(self.root, 2, include_work=True))
        work = [
            {"7": [777, k * 1200, k * 900, k * 60000, k * 90000, 0]}
            for k in range(len(self.samples))
        ]

        def summary():
            (self.root / "counters.json").write_text(
                json.dumps(dict(route="vk-pack", samples=self.samples, work=work))
            )
            return list(q.summarize(self.root, 2, include_work=True))

        result = summary()[0]
        self.assertEqual(result["cycles_per_cpu_ns"], 3)
        self.assertEqual(result["p_core_pct"], 75)
        self.assertEqual(result["minst"], 0.03)
        self.assertEqual(result["mcycles"], 0.045)
        self.assertEqual(result["process_mj"], "")
        self.assertEqual(result["renderer_minst"], "")
        for field, bad in ((0, 778), (1, 10), (2, 10000), (3, 1), (4, 0), (5, -1)):
            old = work[3]["7"][field]
            work[3]["7"][field] = bad
            with self.subTest(field=field), self.assertRaises(ValueError):
                summary()
            work[3]["7"][field] = old

    def test_work_separates_renderer_from_total(self):
        before = [0, {"7": ["portwyn-vmm", 0, 0, 0], "8": ["virgl_render_server", 0, 0, 0]}]
        after = [1, {"7": ["portwyn-vmm", 0, 30, 0], "8": ["virgl_render_server", 0, 10, 1]}]
        left = {pid: [42, 0, 0, 0, 0, 0] for pid in before[1]}
        right = {
            "7": [42, 900, 600, 300000, 90000, 3000000],
            "8": [42, 300, 300, 100000, 40000, 1000000],
        }
        result = q.work_per_trial(before, after, left, left, right, 2)
        self.assertEqual(result["cycles_per_cpu_ns"], 3.25)
        self.assertEqual(result["renderer_cycles_per_cpu_ns"], 4)
        self.assertEqual(result["vmm_cycles_per_cpu_ns"], 3)
        self.assertEqual(result["vmm_minst"], 0.15)
        self.assertEqual(result["renderer_process_mj"], 0.5)
        self.assertEqual(result["process_mj"], 2)
        self.assertEqual(result["renderer_p_core_pct"], 100)
        self.assertEqual(result["p_core_pct"], 75)

    def test_renderer_accounting(self):
        p = {"7": ["portwyn-vmm", 5, 20, 0], "9": ["virgl_render_server", 5, 20, 3]}
        r = {"7": ["portwyn-vmm", 5, 40, 0], "9": ["virgl_render_server", 5, 50, 9]}
        self.assertEqual(q.per_trial([0, p], [1, r], "portwyn-pack", 2), (25, 3, 15))

    def test_phase_controls_allow_idle_renderer_but_require_its_presence(self):
        left = {"1": ["portwyn-vmm", 5, 0, 0], "2": ["virgl_render_server", 5, 0, 0]}
        right = {"1": ["portwyn-vmm", 5, 42, 0], "2": ["virgl_render_server", 5, 0, 0]}

        def measure(case):
            return q.per_trial([0, left], [1, right], "portwyn-phases", 2, scenario=case)

        self.assertEqual(measure("signal"), (21, 0, 0))
        for name in ("replay-1", "fresh-256", None):
            with self.subTest(name=name), self.assertRaises(ValueError):
                measure(name)
        del left["2"], right["2"]
        with self.assertRaisesRegex(ValueError, "missing renderer"):
            measure("signal")

    def test_mixed_draw_counts_and_order_match_all_routes(self):
        order = ["stable", "push", "even", "even-push", "cluster", "cluster-push"]
        for route in ("vk-mix", "metal-mix", "portwyn-vk-mix", "portwyn-mix", "cx-mix"):
            self.assertEqual(q.planned(route), order + order[::-1] + order[3:] + order[:3])
            self.assertEqual(set(q.matrix(route).values()), {(5076, 1, 1, 1, 1)})
        self.assertTrue(q.process_matches("cx-mix", "C:\\QueueMix.exe", ""))

    def test_present_fences_keep_one_host_wait(self):
        route = "vk-fences-handoff"
        cases = q.matrix(route)
        self.assertEqual(cases, q.matrix("portwyn-vk-fences-handoff"))
        self.assertEqual(cases["work-pair"], cases["work-extra"])
        self.assertEqual(cases["work-single"], (32, 1, 1, 2, 1))
        self.assertEqual(cases["empty-pair"], (0, 0, 1, 3, 1))
        self.assertEqual(len(q.planned(route)), 18)
        self.assertTrue(q.process_matches(route, "/tmp/shapes-vk-fences-handoff", ""))
        self.assertFalse(q.process_matches(route, "/tmp/shapes-vk-handoff", ""))

    def test_handoff_changes_wait_count_independently(self):
        dx = q.matrix("portwyn-handoff")
        self.assertEqual(dx, q.matrix("cx-handoff"))
        vk = q.matrix("portwyn-vk-handoff")
        self.assertEqual(vk, q.matrix("vk-handoff"))
        self.assertEqual(dx["work-batch"], (32, 1, 8, 1, 1))
        self.assertEqual(dx["work-split"], (32, 1, 8, 8, 1))
        self.assertEqual(dx["work-drain"], (32, 1, 8, 8, 8))
        self.assertEqual(vk["work-signals"], dx["work-split"])
        self.assertNotIn("empty-fence", dx)
        self.assertTrue(q.process_matches("cx-handoff", "C:\\QueueHandoff.exe", ""))
        for name in ("work", "work-fence", "work-signals", "unknown"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "activity"):
                q.per_trial(
                    [0, {"7": ["shapes-vk-handoff", 5, 10, 0]}],
                    [1, {"7": ["shapes-vk-handoff", 5, 20, 0]}],
                    "vk-handoff",
                    1,
                    scenario=name,
                )

    def test_closing_cpu_precedes_expensive_queries(self):
        calls = []

        def output(argv, **kwargs):
            calls.append(argv[0])
            if argv[0] == "ioreg":
                return q.plistlib.dumps([])
            return "123 5 /tmp/shapes-vk-handoff\n"

        def usage(lib, pid, ratio, work):
            calls.append(pid)
            return 123 if "ps" not in calls else 456

        def timebase(pointer):
            units = q.ctypes.cast(pointer, q.ctypes.POINTER(q.ctypes.c_uint32))
            units[0] = units[1] = 1

        audit = []
        with (
            patch.object(q.ctypes, "CDLL") as lib,
            patch.object(q.subprocess, "check_output", output),
            patch.object(q, "process_usage", usage),
        ):
            lib.return_value.mach_timebase_info.side_effect = timebase
            _, rows = q.sample("vk-handoff", "", closing={"123": []}, audit=audit)
            self.assertEqual(calls, ["123", "ioreg", "ps", "123"])
            self.assertEqual(rows["123"][2], 123)
            self.assertEqual(audit[0][1]["123"], 456)
            with self.assertRaisesRegex(ValueError, "process set"):
                q.sample("vk-handoff", "", closing={"124": []})

    def test_phase_order_and_excluded_intervals(self):
        route = "cx-phases"
        self.assertEqual(q.matrix(route), q.matrix("portwyn-phases"))
        for native in ("metal-phases", "metal-concurrent-phases"):
            cases = q.matrix(native)
            self.assertEqual(list(cases), ["fresh-1", "fresh-256", "record-1", "record-256"])
            self.assertEqual(cases, {name: q.matrix(route)[name] for name in cases})
            self.assertTrue(q.process_matches(native, "shapes-" + native[:-6] + "tables", ""))
        rows = self.rows[:1]
        samples = []
        for k, name in enumerate(q.planned(route)):
            record = int(name.startswith(("fresh-", "record-")))
            wait = int(not name.startswith("record-"))
            rows.append(
                [
                    "dx12",
                    k,
                    k // 8,
                    name,
                    k + 1,
                    *q.matrix(route)[name],
                    record,
                    wait,
                    wait,
                    record + 2 * wait,
                ]
            )
            for t in (2 * k, 2 * k + 1):
                samples.append([t, {"1": ["QueueTables.exe", 5, t, t]}])
        (self.root / "counters.json").write_text(json.dumps(dict(route=route, samples=samples)))

        def summarize():
            with (self.root / "output.csv").open("w", newline="") as f:
                csv.writer(f).writerows(rows)
            return list(q.summarize(self.root, 1))

        self.assertEqual(len(summarize()), 8)
        for index in (3, 7):
            original = rows[index][10:]
            rows[index][10:] = [1, 1, 1, 3]
            with self.assertRaisesRegex(ValueError, "included"):
                summarize()
            rows[index][10:] = original

    def test_indexed_scale_routes_match(self):
        cases = q.matrix("metal-scale")
        self.assertEqual(
            [row[0] for row in cases.values()], [1, 100, 1000, 5000, 10000] + [5000] * 5
        )
        self.assertTrue(all(row[1:] == (1, 1, 1, 1) for row in cases.values()))
        for route in ("metal-scale", "vk-scale", "portwyn-vk-scale", "portwyn-scale", "cx-scale"):
            self.assertEqual(q.planned(route), q.planned("metal-scale"))
            self.assertEqual(q.matrix(route), cases)
            self.assertIn(route, q.ROUTES)
        for route, exe in (
            ("cx-scale", "QueueScale.exe"),
            ("vk-scale", "shapes-vk-scale"),
            ("metal-scale", "shapes-metal-scale"),
        ):
            self.assertTrue(q.process_matches(route, "/tmp/" + exe, ""))
            left = {"7": [exe, 0, 10, 20]}
            right = {"7": [exe, 0, 20, 30]}
            self.assertEqual(q.per_trial([0, left], [1, right], route, 2, 0), (5, 5, 0))
            with self.assertRaises(ValueError):
                q.per_trial([0, left], [1, right], "vk-pack", 2, 0)

    def test_table_offsets_keep_dispatches_and_queue_work_fixed(self):
        for route in ("metal-tables", "metal-concurrent-tables", "portwyn-tables", "cx-tables"):
            self.assertEqual(set(q.matrix(route).values()), {(256, 1, 1, 1, 1)})
            self.assertEqual(
                q.planned(route), [f"table-{n}" for n in (1, 64, 256, 256, 64, 1, 64, 256, 1)]
            )
        self.assertTrue(q.process_matches("metal-tables", "/tmp/shapes-metal-tables", ""))
        self.assertTrue(q.process_matches("cx-tables", "/tmp/QueueTables.exe", ""))

    def test_root_layout_cases_hold_draws_and_queue_work_fixed(self):
        cases = ["static", "rewrite", "rotate", "resend", "switch", "spread"]
        for route in ("portwyn-roots", "cx-roots"):
            self.assertEqual(q.ROUTES[route], "dx12")
            self.assertEqual(q.matrix(route), dict.fromkeys(cases, (5076, 1, 1, 1, 1)))
            self.assertEqual(q.planned(route), cases + cases[::-1] + cases[3:] + cases[:3])
        exe = "QueueMixRoots.exe"
        self.assertTrue(q.process_matches("cx-roots", "/tmp/" + exe, ""))
        left = {"7": [exe, 0, 10, 20]}
        right = {"7": [exe, 0, 20, 30]}
        self.assertEqual(q.per_trial([0, left], [1, right], "cx-roots", 2, 0), (5, 5, 0))
        with self.assertRaises(ValueError):
            q.per_trial([0, left], [1, right], "cx-addresses", 2, 0)

    def test_address_queries_hold_draws_and_queue_work_fixed(self):
        cases = dict.fromkeys(("created", "first-use", "always"), (5076, 1, 1, 1, 1))
        for route in ("portwyn-addresses", "cx-addresses"):
            self.assertEqual(q.ROUTES[route], "dx12")
            self.assertEqual(q.matrix(route), cases)
            self.assertEqual(q.planned(route).count("always"), 3)
        exe = "QueueMixAddresses.exe"
        self.assertTrue(q.process_matches("cx-addresses", "/tmp/" + exe, ""))
        left = {"7": [exe, 0, 10, 20]}
        right = {"7": [exe, 0, 20, 30]}
        self.assertEqual(q.per_trial([0, left], [1, right], "cx-addresses", 2, 0), (5, 5, 0))
        with self.assertRaises(ValueError):
            q.per_trial([0, left], [1, right], "cx-mix", 2, 0)

    def test_bindings_hold_geometry_and_queue_work_fixed(self):
        cases = q.matrix("metal-bindings")
        self.assertEqual(len(cases), 9)
        self.assertTrue({"stable", "bind-only", "rewrite-only", "rebind"} <= cases.keys())
        self.assertEqual(set(cases.values()), {(5000, 1, 1, 1, 1)})
        for route in ("vk-bindings", "portwyn-vk-bindings", "portwyn-bindings", "cx-bindings"):
            self.assertIn(route, q.ROUTES)
            self.assertEqual(q.planned(route), q.planned("metal-bindings"))
        for route, exe in (
            ("cx-bindings", "QueueBindings.exe"),
            ("metal-bindings", "shapes-metal-bindings"),
            ("vk-bindings", "shapes-vk-bindings"),
        ):
            self.assertTrue(q.process_matches(route, "/tmp/" + exe, ""))
            left = {"7": [exe, 0, 10, 20]}
            right = {"7": [exe, 0, 20, 30]}
            self.assertEqual(q.per_trial([0, left], [1, right], route, 2, 0), (5, 5, 0))
            with self.assertRaises(ValueError):
                q.per_trial([0, left], [1, right], route.replace("bindings", "scale"), 2, 0)

    def test_normal_priority_requires_explicit_selection(self):
        before = {"7": ["shapes-vk", 0, 10, 20]}
        after = {"7": ["shapes-vk", 0, 30, 30]}
        with self.assertRaises(ValueError):
            q.per_trial([0, before], [1, after], "vk", 2)
        self.assertEqual(q.per_trial([0, before], [1, after], "vk", 2, 0), (10, 5, 0))
