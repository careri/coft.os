#!/usr/bin/env python3
"""Unit tests for elfinfo.py.

    tools/viz/test_elfinfo.py

Parsers are tested on trimmed copies of real readelf/nm/objdump output. If a debug kernel is built,
`analyse()` is also checked against it.
"""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elfinfo  # noqa: E402

READELF_SECTIONS = """\
  [Nr] Name              Type            Addr     Off    Size   ES Flg Lk Inf Al
  [ 0]                   NULL            00000000 000000 000000 00      0   0  0
  [ 1] .multiboot        PROGBITS        00100000 001000 00000c 00   A  0   0  4
  [ 2] .text             PROGBITS        00101000 002000 0104f3 00  AX  0   0 4096
  [ 3] .rodata           PROGBITS        00112000 013000 00337c 00 AMS  0   0 4096
  [ 4] .data             PROGBITS        00116000 017000 000018 00  WA  0   0 4096
  [ 5] .bss              NOBITS          00117000 017018 004000 00  WA  0   0 4096
  [ 6] .comment          PROGBITS        00000000 017018 000094 01  MS  0   0  1
"""

READELF_SEGMENTS = """\
  Type           Offset   VirtAddr   PhysAddr   FileSiz MemSiz  Flg Align
  LOAD           0x001000 0x00100000 0x00100000 0x0000c 0x0000c R   0x1000
  LOAD           0x002000 0x00101000 0x00101000 0x104f3 0x104f3 R E 0x1000
"""

# The same layout after a move to the higher half: linked at 0xC01xxxxx, loaded at 0x1xxxxx.
READELF_SEGMENTS_HIGH = """\
  LOAD           0x002000 0xc0101000 0x00101000 0x104f3 0x104f3 R E 0x1000
"""
READELF_SECTIONS_HIGH = """\
  [ 2] .text             PROGBITS        c0101000 002000 0104f3 00  AX  0   0 4096
"""

NM = """\
00100000 R __kernel_start
00101640 000000c0 t kernel::kmain
001019bd T _start
001019e0 00000035 t kernel::halt_forever
00116004 00000014 d kernel::vga::WRITER
00117000 b boot_stack_bottom
0011b000 B __kernel_end
"""

OBJDUMP = """\
00101640 <kernel::kmain>:
  101640:\tsub    esp,0x48
  10164b:\tcall   101f70 <kernel::serial::init>
  101655:\tcmp    DWORD PTR [esp+0x4c],0x2badb002
  10165d:\tjne    1016fd <kernel::kmain+0xbd>
  1016f0:\tjmp    1019e0 <kernel::halt_forever>
  1016fd:\tcall   101f80 <core::panicking::panic_fmt>

001019bd <_start>:
  1019bd:\tmov    esp,0x11b000
  1019ca:\tcall   101640 <kernel::kmain>
  1019cf:\tcli
  1019d0:\thlt
  1019d1:\tjmp    1019cf <_start+0x12>
  1019d3:\tint3
  1019d4:\tint3

00101f70 <kernel::serial::init>:
  101f70:\tret
"""


class Sections(unittest.TestCase):
    def test_allocated_sections_only(self) -> None:
        sections = elfinfo.parse_sections(READELF_SECTIONS, READELF_SEGMENTS)
        self.assertEqual([s["name"] for s in sections], [".multiboot", ".text", ".rodata", ".data", ".bss"])
        text = sections[1]
        self.assertEqual((text["vma"], text["lma"], text["size"], text["flags"]), (0x101000, 0x101000, 0x104F3, "AX"))

    def test_lma_differs_after_higher_half(self) -> None:
        (text,) = elfinfo.parse_sections(READELF_SECTIONS_HIGH, READELF_SEGMENTS_HIGH)
        self.assertEqual((text["vma"], text["lma"]), (0xC0101000, 0x00101000))


class Symbols(unittest.TestCase):
    def test_kinds_and_sizes(self) -> None:
        symbols = {s["name"]: s for s in elfinfo.parse_symbols(NM)}
        self.assertEqual(symbols["kernel::kmain"]["kind"], "function")
        self.assertEqual(symbols["kernel::vga::WRITER"]["kind"], "data")
        self.assertEqual(symbols["boot_stack_bottom"]["kind"], "bss")

    def test_missing_function_size_comes_from_next_symbol(self) -> None:
        symbols = {s["name"]: s for s in elfinfo.parse_symbols(NM)}
        self.assertEqual(symbols["_start"]["size"], 0x1019E0 - 0x1019BD)


class Disassembly(unittest.TestCase):
    def setUp(self) -> None:
        self.functions = {f["name"]: f for f in elfinfo.parse_disassembly(OBJDUMP)}

    def test_kinds_and_targets(self) -> None:
        kmain = self.functions["kernel::kmain"]["instructions"]
        call = kmain[1]
        self.assertEqual((call["kind"], call["target"], call["target_function"]),
                         ("call", 0x101F70, "kernel::serial::init"))
        self.assertEqual(kmain[3]["kind"], "branch")
        self.assertEqual(kmain[3]["target_offset"], 0xBD)
        self.assertEqual(kmain[4]["kind"], "jmp")

    def test_int3_padding_is_dropped(self) -> None:
        start = self.functions["_start"]["instructions"]
        self.assertEqual([i["text"].split()[0] for i in start], ["mov", "call", "cli", "hlt", "jmp"])

    def test_lengths_from_next_address(self) -> None:
        start = self.functions["_start"]["instructions"]
        self.assertEqual(start[0]["length"], 0x1019CA - 0x1019BD)

    def test_call_graph_with_tail_jump(self) -> None:
        graph = elfinfo.call_graph(elfinfo.parse_disassembly(OBJDUMP))
        self.assertEqual(graph["_start"], ["kernel::kmain"])
        # call, tail jmp to another function's start, call; not the local jne or the jmp in _start
        self.assertEqual(graph["kernel::kmain"],
                         ["kernel::serial::init", "kernel::halt_forever", "core::panicking::panic_fmt"])


class Multiboot(unittest.TestCase):
    def test_decode(self) -> None:
        header = struct.pack("<III", elfinfo.MULTIBOOT_MAGIC, 3, (-(elfinfo.MULTIBOOT_MAGIC + 3)) & 0xFFFFFFFF)
        info = elfinfo.decode_multiboot(b"\0" * 0x1000 + header, lambda offset: 0x100000 + offset - 0x1000)
        self.assertTrue(info["valid"])
        self.assertEqual(info["address"], 0x100000)
        self.assertEqual(info["flag_bits"], {"page_align_modules": True, "memory_map": True,
                                             "address_fields": False})

    def test_missing(self) -> None:
        self.assertIsNone(elfinfo.decode_multiboot(b"\0" * 0x3000, lambda offset: offset))


@unittest.skipUnless(elfinfo.DEFAULT_KERNEL.is_file(), "no debug kernel built")
class RealKernel(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.info = elfinfo.analyse(elfinfo.DEFAULT_KERNEL)

    def test_entry_is_start(self) -> None:
        start = next(f for f in self.info["functions"] if f["name"] == "_start")
        self.assertEqual(self.info["kernel"]["entry"], start["address"])

    def test_boot_chain(self) -> None:
        graph = self.info["call_graph"]
        self.assertEqual(graph["_start"], ["kernel::kmain"])
        for callee in ("kernel::serial::init", "kernel::vga::init", "kernel::console::_print"):
            self.assertIn(callee, graph["kernel::kmain"])

    def test_multiboot_header_first(self) -> None:
        self.assertTrue(self.info["multiboot"]["valid"])
        self.assertEqual(self.info["multiboot"]["address"], self.info["kernel_range"]["start"])

    def test_every_instruction_has_a_length(self) -> None:
        for function in self.info["functions"]:
            for instruction in function["instructions"]:
                self.assertIsInstance(instruction["length"], int, (function["name"], instruction))


if __name__ == "__main__":
    unittest.main()
