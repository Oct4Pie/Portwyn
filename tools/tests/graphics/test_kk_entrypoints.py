import unittest
from unittest.mock import patch

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.build import kk_entrypoints as entries


class EntryPointTests(unittest.TestCase):
    def test_only_absent_internal_commands_are_removed(self):
        missing, defined = entries.symbols("""
0000000000003030 (__TEXT,__text) non-external _kk_CmdDraw
                 (undefined) weak external _kk_CmdDrawIndexed (dynamically looked up)
                 (undefined) weak external _wsi_CreateSwapchainKHR (dynamically looked up)
                 (undefined) weak external _vk_common_QueueSubmit (dynamically looked up)
                 (undefined) weak external _vk_cmd_enqueue_CmdDraw (dynamically looked up)
                 (undefined) weak external _vk_cmd_enqueue_unless_primary_CmdDraw (dynamically looked up)
                 (undefined) weak external _kk_CreateDevice (from libSystem)
                 (undefined) weak external _pthread_mutexattr_init (from libSystem)
                 (undefined) external _kk_DestroyDevice (dynamically looked up)
""")
        self.assertEqual(defined, {"kk_CmdDraw"})
        result = entries.resolve({
            "direct": "  .CmdDraw = kk_CmdDraw,\n  .CmdDrawIndexed = kk_CmdDrawIndexed,\n",
            "common": ".QueueSubmit = vk_common_QueueSubmit,\n.CreateDevice = kk_CreateDevice,\n",
            "wsi": ".CreateSwapchainKHR = wsi_CreateSwapchainKHR,\n",
            "enqueue": ".CmdDraw = vk_cmd_enqueue_CmdDraw,\n"
                       ".CmdDraw = vk_cmd_enqueue_unless_primary_CmdDraw,\n",
        }, missing)
        self.assertEqual(result["direct"], "  .CmdDraw = kk_CmdDraw,\n  .CmdDrawIndexed = NULL,\n")
        self.assertEqual(result["common"], ".QueueSubmit = NULL,\n.CreateDevice = kk_CreateDevice,\n")
        self.assertEqual(result["wsi"], ".CreateSwapchainKHR = NULL,\n")
        self.assertEqual(result["enqueue"], ".CmdDraw = NULL,\n.CmdDraw = NULL,\n")

    def test_reject_ambiguous_matches_and_new_layouts(self):
        line = ".CmdDraw = kk_CmdDraw,\n"
        for table in ("", line * 2, ".Different = kk_CmdDraw,\n", "/* " + line):
            with self.subTest(table=table), self.assertRaises(ValueError):
                entries.resolve({"kk": table}, {"kk_CmdDraw"})
        with self.assertRaises(ValueError):
            entries.resolve({"kk": line}, set())
        with self.assertRaises(ValueError):
            entries.symbols("unrecognized format")

    def test_relink_requires_all_definitions_and_no_remaining_lookups(self):
        expected = {"kk_CmdDraw"}
        for unresolved, after in ((expected, expected), (set(), set()),
                                  (set(), expected | {"kk_CmdDispatch"})):
            with patch.object(entries, "read_symbols", return_value=(unresolved, after)):
                with self.assertRaises(ValueError):
                    entries.verify("rebuilt", expected)
        with patch.object(entries, "read_symbols", return_value=(set(), expected)):
            entries.verify("rebuilt", expected)
