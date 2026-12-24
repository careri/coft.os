#!/usr/bin/env python3
"""Unit tests for trace.py: log parsing, call stack, loop collapsing, spans, firmware regions.
No QEMU needed: the PCs come from a small made-up program."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import trace  # noqa: E402  (tools/viz/trace.py, not the standard library's)


def fn(name, address, *instructions):
    """A function for the instruction map: instructions are (offset, kind, length)."""
    return {"name": name, "address": address,
            "instructions": [{"address": address + off, "kind": kind, "length": length}
                             for off, kind, length in instructions]}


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
    return trace.analyse_trace(pcs, {"functions": functions})


class ParseLog(unittest.TestCase):
    LINE = "Trace 0: 0x7f1234567890 [00000000/0000000000101640/00000000/ff020000] kernel::kmain\n"

    def test_linear_pc(self):
        self.assertEqual(list(trace.parse_exec_log(["Linking TBs\n", self.LINE])), [0x101640])

    def test_unknown_format_is_an_error(self):
        with self.assertRaises(trace.TraceFormatError):
            list(trace.parse_exec_log(["Trace 0: [0101640] kmain\n"]))

    def test_empty_log_is_an_error(self):
        with self.assertRaises(trace.TraceFormatError):
            list(trace.parse_exec_log(["nothing here\n"]))


class CallStack(unittest.TestCase):
    def setUp(self):
        self.root, self.warnings = trace.build_tree(PCS, trace.InstructionMap(FUNCTIONS))

    def test_nesting(self):
        (start,) = self.root.items
        self.assertEqual(start.function, 0x100)
        main = start.items[1]
        self.assertEqual((main.function, main.ret), (0x200, 0x105))
        calls = [item.function for item in main.items if isinstance(item, trace.Node)]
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
        _root, warnings = trace.build_tree(pcs, trace.InstructionMap(FUNCTIONS))
        self.assertEqual(len(warnings), 1)

    def test_indirect_call_follows_the_real_target(self):
        functions = [fn("caller", 0x100, (0, "call", 3), (3, "hlt", 1)), FUNCTIONS[2]]
        root, _ = trace.build_tree([0x100, *PUT, 0x103], trace.InstructionMap(functions))
        caller = root.items[0]
        self.assertEqual((caller.items[1].function, caller.items[1].ret), (0x300, 0x103))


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
        regions = trace.firmware_regions(blocks, 512, roms, {"start": 0x100000, "end": 0x11B000},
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
