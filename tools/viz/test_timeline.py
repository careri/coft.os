#!/usr/bin/env python3
"""Unit tests for timeline.py: log parsing, call stack, loop collapsing, spans, firmware regions.
No QEMU needed: the PCs come from a small made-up program."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import timeline  # noqa: E402


def fn(name, address, *instructions):
    """A function for the instruction map: instructions are (offset, kind, length[, target])."""
    return {"name": name, "address": address,
            "instructions": [{"address": address + ins[0], "kind": ins[1], "length": ins[2],
                              **({"target": ins[3]} if len(ins) > 3 else {})}
                             for ins in instructions]}


# _start (0x100): call main; hlt
# main   (0x200): call put; loop body: call put, dec, jne (x3); jmp tail
# put    (0x300): two instructions, ret
# tail   (0x400): ret
FUNCTIONS = [
    fn("_start", 0x100, (0, "call", 5), (5, "hlt", 1)),
    fn("main", 0x200, (0, "call", 5), (5, "call", 5), (10, "other", 1), (11, "branch", 2),
       (13, "jmp", 5)),
    fn("put", 0x300, (0, "other", 1), (1, "other", 1), (2, "ret", 1)),
    fn("tail", 0x400, (0, "ret", 1)),
]
PUT = [0x300, 0x301, 0x302]
LOOP_ITERATION = [0x205, *PUT, 0x20A, 0x20B]
PCS = ([0x100, 0x200, *PUT] + LOOP_ITERATION * 3 + [0x20D, 0x400, 0x105])


def analysed(pcs=PCS, functions=FUNCTIONS):
    return timeline.analyse_trace(pcs, {"functions": functions})


class ParseLog(unittest.TestCase):
    LINE = "Trace 0: 0x7f1234567890 [00000000/0000000000101640/00000000/ff020000] kernel::kmain\n"

    def test_linear_pc(self):
        self.assertEqual(list(timeline.parse_exec_log(["Linking TBs\n", self.LINE])), [0x101640])

    def test_unknown_format_is_an_error(self):
        with self.assertRaises(timeline.TraceFormatError):
            list(timeline.parse_exec_log(["Trace 0: [0101640] kmain\n"]))

    def test_cut_last_line_is_ignored(self):
        cut = self.LINE[:40]  # QEMU killed while writing the line
        self.assertEqual(list(timeline.parse_exec_log([self.LINE, cut])), [0x101640])

    def test_breakpoint_pc_at_the_end_is_dropped(self):
        self.assertEqual(list(timeline.without_last(iter([1, 2, 3]), 3)), [1, 2])
        self.assertEqual(list(timeline.without_last(iter([1, 3, 2]), 3)), [1, 3, 2])
        self.assertEqual(list(timeline.without_last(iter([1, 2]), None)), [1, 2])

    def test_empty_log_is_an_error(self):
        with self.assertRaises(timeline.TraceFormatError):
            list(timeline.parse_exec_log(["nothing here\n"]))


class CallStack(unittest.TestCase):
    def setUp(self):
        self.root, self.warnings = timeline.build_tree(PCS, timeline.InstructionMap(FUNCTIONS))

    def test_nesting(self):
        (start,) = self.root.items
        self.assertEqual(start.function, 0x100)
        main = start.items[1]
        self.assertEqual((main.function, main.ret), (0x200, 0x105))
        calls = [item.function for item in main.items if isinstance(item, timeline.Node)]
        self.assertEqual(calls, [0x300] * 4)
        self.assertEqual(self.warnings, [])

    def test_tail_jump_replaces_the_frame(self):
        (start,) = self.root.items
        # main tail-jumps to tail: tail is a sibling of main under _start, returning where main would.
        tail = start.items[2]
        self.assertEqual((tail.function, tail.ret), (0x400, 0x105))
        self.assertEqual(start.items[3], 0x105)

    def test_ret_to_unknown_address_warns(self):
        pcs = [0x100, 0x200, *PUT, 0x999]
        _root, warnings = timeline.build_tree(pcs, timeline.InstructionMap(FUNCTIONS))
        self.assertEqual(len(warnings), 1)

    def test_indirect_call_follows_the_real_target(self):
        functions = [fn("caller", 0x100, (0, "call", 3), (3, "hlt", 1)), FUNCTIONS[2]]
        root, _ = timeline.build_tree([0x100, *PUT, 0x103], timeline.InstructionMap(functions))
        caller = root.items[0]
        self.assertEqual((caller.items[1].function, caller.items[1].ret), (0x300, 0x103))


# M (0x500) calls A (0x600); an interrupt enters handler H (0x700) in the middle of A;
# H returns with iret to the next instruction of A.
INTERRUPT_FUNCTIONS = [
    fn("M", 0x500, (0, "call", 5), (5, "hlt", 1)),
    fn("A", 0x600, (0, "other", 1), (1, "other", 1), (2, "other", 1), (3, "ret", 1)),
    fn("H", 0x700, (0, "other", 1), (1, "iret", 1)),
]
INTERRUPT_PCS = [0x500, 0x600, 0x700, 0x701, 0x601, 0x602, 0x603, 0x505]


class Interrupts(unittest.TestCase):
    def test_handler_nests_in_the_interrupted_function(self):
        root, warnings = timeline.build_tree(INTERRUPT_PCS, timeline.InstructionMap(INTERRUPT_FUNCTIONS))
        self.assertEqual(warnings, [])
        m = root.items[0]
        calls = [item for item in m.items if isinstance(item, timeline.Node)]
        self.assertEqual([c.function for c in calls], [0x600])  # A once, not split in two
        a = calls[0]
        (h,) = [item for item in a.items if isinstance(item, timeline.Node)]
        self.assertEqual((h.function, h.interrupt), (0x700, True))
        self.assertEqual([i for i in a.items if isinstance(i, int)], [0x600, 0x601, 0x602, 0x603])

    def test_interrupt_span_kind_and_depth(self):
        spans = analysed(INTERRUPT_PCS, INTERRUPT_FUNCTIONS)["spans"]
        self.assertEqual([(s[0], s[1], s[4]) for s in spans],
                         [("call", 0x500, 0), ("call", 0x600, 1), ("interrupt", 0x700, 2)])

    def test_iret_without_interrupt_frame_warns(self):
        functions = [fn("H", 0x700, (0, "iret", 1)), fn("X", 0x800, (0, "hlt", 1))]
        _root, warnings = timeline.build_tree([0x700, 0x800], timeline.InstructionMap(functions))
        self.assertEqual(len(warnings), 1)

    # M calls A; A: jmp to its next part, call B, ret. B: one instruction, ret. Direct targets known.
    CONTROL = [
        fn("M", 0x500, (0, "call", 5, 0x600), (5, "hlt", 1)),
        fn("A", 0x600, (0, "jmp", 2, 0x602), (2, "call", 5, 0x800), (7, "ret", 1)),
        fn("H", 0x700, (0, "other", 1), (1, "iret", 1)),
        fn("B", 0x800, (0, "other", 1), (1, "ret", 1)),
    ]
    HANDLER = [0x700, 0x701]

    def tree(self, pcs):
        root, warnings = timeline.build_tree(pcs, timeline.InstructionMap(self.CONTROL))
        self.assertEqual(warnings, [])
        m = root.items[0]
        (a,) = [item for item in m.items if isinstance(item, timeline.Node)]
        self.assertEqual((a.function, a.interrupt), (0x600, False))
        return a

    @staticmethod
    def children(node):
        return [(item.function, item.interrupt) for item in node.items if isinstance(item, timeline.Node)]

    def test_without_interrupt(self):
        a = self.tree([0x500, 0x600, 0x602, 0x800, 0x801, 0x607, 0x505])
        self.assertEqual(self.children(a), [(0x800, False)])

    def test_interrupt_after_jmp(self):
        a = self.tree([0x500, 0x600, *self.HANDLER, 0x602, 0x800, 0x801, 0x607, 0x505])
        self.assertEqual(self.children(a), [(0x700, True), (0x800, False)])

    def test_interrupt_after_call(self):
        a = self.tree([0x500, 0x600, 0x602, *self.HANDLER, 0x800, 0x801, 0x607, 0x505])
        (b,) = [item for item in a.items if isinstance(item, timeline.Node)]
        self.assertEqual((b.function, b.ret), (0x800, 0x607))
        self.assertEqual(self.children(b), [(0x700, True)])
        self.assertEqual([i for i in b.items if isinstance(i, int)], [0x800, 0x801])

    def test_interrupt_after_ret(self):
        a = self.tree([0x500, 0x600, 0x602, 0x800, 0x801, *self.HANDLER, 0x607, 0x505])
        self.assertEqual(self.children(a), [(0x800, False), (0x700, True)])

    def test_tail_jump_is_not_an_interrupt(self):
        root, _ = timeline.build_tree(PCS, timeline.InstructionMap(FUNCTIONS))
        nodes, pending = [], list(root.items)
        while pending:
            item = pending.pop()
            if isinstance(item, timeline.Node):
                nodes.append(item)
                pending.extend(item.items)
        self.assertFalse(any(node.interrupt for node in nodes))


class Loops(unittest.TestCase):
    def test_identical_iterations_collapse(self):
        result = analysed()
        loops = [s for s in result["spans"] if s[0] == "loop"]
        self.assertEqual(len(loops), 1)
        kind, function, start, end, depth, repeat, instructions = loops[0]
        self.assertEqual((repeat, instructions, end - start), (3, 18, 6))
        self.assertEqual(depth, 1)  # inside main, which is at depth 1
        self.assertEqual(result["instructions"], len(PCS))
        self.assertEqual(len(result["pcs"]), len(PCS) - 12)

    def test_different_iterations_stay(self):
        other = [0x205, *PUT, 0x20A, 0x20B]
        pcs = [0x100, 0x200, *PUT, *LOOP_ITERATION, *other[:-1], 0x20D, 0x400, 0x105]
        self.assertFalse([s for s in analysed(pcs)["spans"] if s[0] == "loop" and s[5] > 2])

    def test_nested_loops(self):
        inner = [0x20A, 0x20B] * 4
        pcs = [0x100, 0x200] + [0x205, *PUT, *inner] * 5 + [0x20D, 0x400, 0x105]
        loops = sorted((s for s in analysed(pcs)["spans"] if s[0] == "loop"), key=lambda s: -s[6])
        self.assertEqual([s[5] for s in loops], [5, 4])
        self.assertEqual(loops[0][6], 5 * (1 + 3 + 8))


class Spans(unittest.TestCase):
    def test_depths_and_ranges(self):
        result = analysed()
        calls = [s for s in result["spans"] if s[0] == "call"]
        self.assertEqual([(s[1], s[4]) for s in calls],
                         [(0x100, 0), (0x200, 1), (0x300, 2), (0x300, 2), (0x400, 1)])
        start = calls[0]
        self.assertEqual((start[2], start[3]), (0, len(result["pcs"])))
        for span in result["spans"]:
            self.assertLessEqual(span[2], span[3])


class Firmware(unittest.TestCase):
    def test_regions(self):
        roms = [{"start": 0xC0000, "size": 0x9A00}, {"start": 0xCA000, "size": 0x400}]
        blocks = {0xFFFFFFF0 // 512: 1, 0xF0000 // 512: 10, 0xE1000 // 512: 100, 0xC0200 // 512: 50,
                  0xCA200 // 512: 5, 0xD6000 // 512: 7, 0x1FB0000 // 512: 30, 0x101000 // 512: 9}
        regions = timeline.firmware_regions(blocks, 512, roms, [{"start": 0x100000, "end": 0x11B000}],
                                         handoff_pc=0xCA29E)
        by_name = {r["name"]: r["tbs"] for r in regions}
        self.assertEqual(by_name, {
            "BIOS ROM below 4 GiB (reset vector)": 1, "SeaBIOS, real mode": 10,
            "SeaBIOS, 32-bit": 100, "VGA BIOS": 50, "Multiboot loader (multiboot_dma.bin)": 5,
            "SeaBIOS, other (0xC0000-0xDFFFF)": 7, "SeaBIOS, relocated (top of RAM)": 30,
            "Kernel": 9})
        relocated = next(r for r in regions if r["name"].startswith("SeaBIOS, relocated"))
        self.assertEqual(relocated["start"], 0x1FB0000)
        self.assertEqual([r["start"] for r in regions], sorted(r["start"] for r in regions))


if __name__ == "__main__":
    unittest.main()
