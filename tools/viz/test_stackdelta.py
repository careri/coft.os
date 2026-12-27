#!/usr/bin/env python3
"""Tests for stackdelta.py: the static ESP-delta pass behind Step out, on made-up functions and
(when it is built) on the real kernel."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elfinfo  # noqa: E402
from stackdelta import Unknown, stack_delta  # noqa: E402

TARGET = elfinfo.TARGET


def function(name: str, address: int, *texts: str) -> dict:
    """A function as elfinfo gives it; each instruction is 2 bytes long, at address, address + 2, ..."""
    instructions = []
    for index, text in enumerate(texts):
        mnemonic, _, operands = text.partition(" ")
        instruction = {"address": address + 2 * index, "text": text, "length": 2,
                       "kind": elfinfo.instruction_kind(mnemonic)}
        target = TARGET.match(operands.strip())
        if target and instruction["kind"] in ("call", "jmp", "branch"):
            instruction["target"] = int(target.group(1), 16)
            instruction["target_function"] = target.group(2)
        instructions.append(instruction)
    return {"name": name, "address": address, "instructions": instructions}


def deltas(fn: dict, functions: dict | None = None) -> list:
    result = []
    for instruction in fn["instructions"]:
        try:
            result.append(stack_delta(fn, instruction["address"], functions or {}))
        except Unknown:
            result.append(None)
    return result


class StraightLine(unittest.TestCase):
    def test_push_pop_sub_add(self):
        fn = function("f", 0x1000, "push esi", "push ebx", "sub esp,0x10", "nop", "add esp,0x10",
                      "pop ebx", "pop esi", "ret")
        self.assertEqual(deltas(fn), [0, 4, 8, 24, 24, 8, 4, 0])

    def test_16_bit_push_and_flags(self):
        fn = function("f", 0x1000, "push ax", "pushf", "pushad", "popad", "popf", "pop ax", "ret")
        self.assertEqual(deltas(fn), [0, 2, 6, 38, 6, 2, 0])

    def test_frame_pointer(self):
        fn = function("f", 0x1000, "push ebp", "mov ebp,esp", "sub esp,0x20", "and esp,0xfffffff0",
                      "nop", "leave", "ret")
        # `and esp` is not followed: unknown from there; `leave` cannot come back to it either.
        self.assertEqual(deltas(fn)[:4], [0, 4, 4, 36])
        self.assertIsNone(deltas(fn)[4])

    def test_mov_esp_ebp_restores(self):
        fn = function("f", 0x1000, "push ebp", "mov ebp,esp", "sub esp,0x20", "mov esp,ebp", "pop ebp", "ret")
        self.assertEqual(deltas(fn), [0, 4, 4, 36, 4, 0])

    def test_other_writes_to_esp_are_unknown(self):
        for text in ("mov esp,0x11b000", "lea esp,[esp+0x4]", "xchg esp,eax", "pop esp", "enter 0x8,0x0"):
            fn = function("f", 0x1000, text, "nop")
            with self.assertRaises(Unknown, msg=text):
                stack_delta(fn, 0x1002, {})

    def test_reading_esp_changes_nothing(self):
        fn = function("f", 0x1000, "cmp esp,0x100", "mov eax,esp", "lea eax,[esp+0x8]", "nop")
        self.assertEqual(deltas(fn), [0, 0, 0, 0])

    def test_negative_constant(self):
        # objdump prints `add esp,-128` (a 128-byte frame in one byte) as 0xffffff80.
        fn = function("f", 0x1000, "add esp,0xffffff80", "nop", "sub esp,0xffffff80", "ret")
        self.assertEqual(deltas(fn), [0, 128, 128, 0])

    def test_not_an_instruction(self):
        with self.assertRaises(Unknown):
            stack_delta(function("f", 0x1000, "nop"), 0x1001, {})


class Calls(unittest.TestCase):
    def test_call_is_balanced(self):
        callee = function("g", 0x2000, "ret")
        fn = function("f", 0x1000, "sub esp,0x8", "call 2000 <g>", "nop")
        self.assertEqual(deltas(fn, {0x2000: callee}), [0, 8, 8])

    def test_callee_that_pops_its_argument(self):
        callee = function("g", 0x2000, "nop", "ret 0x4")
        fn = function("f", 0x1000, "sub esp,0x8", "push eax", "call 2000 <g>", "nop")
        self.assertEqual(deltas(fn, {0x2000: callee}), [0, 8, 12, 8])


    def test_call_that_does_not_return_ends_the_path(self):
        # The review's layout: the dead path after `call die` would reach 0x1008 with 16, not 12.
        die = function("die", 0x2000, "hlt", "jmp 2000 <die>")
        fn = function("f", 0x1000, "sub esp,0xc", "je 1008 <f+0x8>", "push eax", "call 2000 <die>",
                      "nop", "add esp,0xc", "ret")
        self.assertEqual(deltas(fn, {0x2000: die}), [0, 12, 12, 16, 12, 12, 0])

    def test_unknown_callee_returns(self):
        fn = function("f", 0x1000, "call eax", "nop")
        self.assertEqual(deltas(fn), [0, 0])


class Flow(unittest.TestCase):
    def test_branches_that_agree(self):
        fn = function("f", 0x1000, "push esi", "je 1008 <f+0x8>", "push eax", "pop eax", "pop esi", "ret")
        self.assertEqual(deltas(fn), [0, 4, 4, 8, 4, 0])

    def test_paths_that_disagree(self):
        # 0x1006 is reached with 4 (after push eax) and with 0 (the jump past it).
        fn = function("f", 0x1000, "je 1004 <f+0x4>", "push eax", "nop", "pop eax", "ret")
        with self.assertRaises(Unknown):
            stack_delta(fn, 0x1006, {})

    def test_a_conflict_after_the_pc_does_not_matter(self):
        # 0x100a is reached with 4 and 8; the rows before it cannot follow it.
        fn = function("f", 0x1000, "push esi", "nop", "je 100a <f+0xa>", "push eax", "nop",
                      "pop eax", "ret")
        self.assertEqual(deltas(fn)[:5], [0, 4, 4, 4, 8])
        with self.assertRaisesRegex(Unknown, "two paths"):
            stack_delta(fn, 0x100c, {})

    def test_loop(self):
        fn = function("f", 0x1000, "push esi", "dec ecx", "jne 1002 <f+0x2>", "pop esi", "ret")
        self.assertEqual(deltas(fn), [0, 4, 4, 4, 0])

    def test_tail_jump_ends_the_path(self):
        fn = function("f", 0x1000, "jmp 3000 <h>", "push eax", "ret")
        with self.assertRaises(Unknown):
            stack_delta(fn, 0x1002, {})

    def test_jump_table_targets_get_the_depth_of_the_jmp(self):
        fn = function("f", 0x1000, "sub esp,0x10", "jmp eax", "nop", "jmp 100a <f+0xa>", "nop",
                      "add esp,0x10", "ret")
        self.assertEqual(deltas(fn), [0, 16, 16, 16, 16, 16, 0])

    def test_unreached_code_is_unknown(self):
        fn = function("f", 0x1000, "jmp 1004 <f+0x4>", "nop", "ret")
        with self.assertRaises(Unknown):
            stack_delta(fn, 0x1002, {})


class RealKernel(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not elfinfo.DEFAULT_KERNEL.is_file():
            raise unittest.SkipTest("no kernel build")
        cls.facts = elfinfo.analyse(elfinfo.DEFAULT_KERNEL)
        cls.functions = {fn["address"]: fn for fn in cls.facts["functions"]}

    def test_every_ret_is_at_depth_0(self):
        """A cross-check of the rules: each reached `ret` must find the return address at ESP."""
        rets = 0
        for fn in self.facts["functions"]:
            for instruction in fn["instructions"]:
                if instruction["kind"] != "ret":
                    continue
                try:
                    delta = stack_delta(fn, instruction["address"], self.functions)
                except Unknown:
                    continue
                self.assertEqual(delta, 0, f"{fn['name']} {instruction['address']:#x}")
                rets += 1
        self.assertGreater(rets, 100)

    def test_kmain(self):
        kmain = next(fn for fn in self.facts["functions"] if fn["name"] == "kernel::kmain")
        # kmain starts with `sub esp,N` (its frame); after it, the return address is at ESP + N.
        first = kmain["instructions"][0]["text"].split()
        self.assertEqual(first[0], "sub")
        frame = int(first[1].split(",")[1], 16)
        self.assertEqual(stack_delta(kmain, kmain["instructions"][1]["address"], self.functions), frame)


if __name__ == "__main__":
    unittest.main()
