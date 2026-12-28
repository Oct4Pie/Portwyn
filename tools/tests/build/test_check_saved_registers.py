import unittest

from tools.build.check_saved_registers import scan


def listing(*instructions: str) -> list[str]:
    return ["0000000180001000 <function>:"] + [f"18000{4096 + 4 * i:x}:     \t{line}" for i, line in enumerate(instructions)]


SAVE = ("sub\tsp, sp, #0x40", "stp\tx27, x30, [sp, #0x10]", "stp\tq8, q9, [sp, #0x20]")
RESTORE = ("ldp\tq8, q9, [sp, #0x20]", "ldp\tx27, x30, [sp, #0x10]", "add\tsp, sp, #0x40", "ret")


class SavedRegisters(unittest.TestCase):
    def lost(self, *instructions):
        return [name for _, name in scan(listing(*instructions))[2]]

    def test_local_in_a_saved_slot(self):
        self.assertEqual(self.lost(*SAVE, "str\tx1, [sp, #0x10]", *RESTORE), ["x27"])

    def test_part_of_a_slot(self):
        self.assertEqual(self.lost(*SAVE, "str\tw8, [sp, #0x14]", *RESTORE), ["x27"])

    def test_slot_of_a_pushed_pair(self):
        self.assertEqual(self.lost("stp\tx19, x20, [sp, #-0x20]!", "str\tw8, [sp]", "ldp\tx19, x20, [sp], #0x20", "ret"),
                         ["x19"])

    def test_locals_of_their_own(self):
        self.assertEqual(self.lost(*SAVE, "str\tx1, [sp, #0x8]", "str\twzr, [sp, #0xc]", *RESTORE), [])

    def test_slot_reused_for_a_temporary(self):
        self.assertEqual(self.lost("sub\tsp, sp, #0x20", "mov\tx9, x0", "str\tx9, [sp, #0x8]", "ldr\tx9, [sp, #0x8]",
                                   "str\tx1, [sp, #0x8]", "ldr\tx9, [sp, #0x8]", "ret"), [])

    def test_other_ways_into_a_slot(self):
        for store in (("add\tx0, sp, #0x10", "bl\t0x180002000"), ("add\tx8, sp, #0x10", "str\tx1, [x8]"),
                      ("add\tx29, sp, #0x30", "stur\tx1, [x29, #-0x20]")):
            with self.subTest(store):
                self.assertEqual(self.lost(*SAVE, *store, *RESTORE), ["x27"])

    def test_frame_made_in_two_steps(self):
        save = ("stp\tx27, x30, [sp, #-0x30]!", "stp\tq8, q9, [sp, #0x10]", "sub\tsp, sp, #0x20")
        restore = ("add\tsp, sp, #0x20", "ldp\tq8, q9, [sp, #0x10]", "ldp\tx27, x30, [sp], #0x30", "ret")
        self.assertEqual(self.lost(*save, "str\tx1, [sp, #0x20]", *restore), ["x27"])
        self.assertEqual(self.lost(*save, "str\tx1, [sp, #0x10]", *restore), [])

    def test_store_after_an_early_return(self):
        self.assertEqual(self.lost(*SAVE, *RESTORE, "str\tx1, [sp, #0x10]", *RESTORE), ["x27"])

    def test_aligned_frame(self):
        self.assertEqual(self.lost("stp\tx19, x20, [sp, #-0x20]!", "sub\tx9, sp, #0x40", "add\tx29, sp, #0x10",
                                   "and\tsp, x9, #0xffffffffffffffc0", "str\tx1, [sp]", "sub\tsp, x29, #0x10",
                                   "ldp\tx19, x20, [sp], #0x20", "ret"), [])

    def test_register_loaded_as_the_second_of_a_pair(self):
        self.assertEqual(self.lost("sub\tsp, sp, #0x30", "ldp\tx8, x27, [x0, #0x10]", "stp\tx27, x29, [sp, #0x10]",
                                   "str\tx1, [sp, #0x10]", "ldr\tx27, [sp, #0x10]", "add\tsp, sp, #0x30", "ret"), [])

    def test_counts(self):
        self.assertEqual(scan(listing(*SAVE, *RESTORE) + ["0000000180002000 <other>:"] +
                              listing(*SAVE, *RESTORE)[1:])[:2], (2, 2))


if __name__ == "__main__":
    unittest.main()
