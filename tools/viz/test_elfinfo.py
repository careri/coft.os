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

LOADS = elfinfo.parse_loads(READELF_SEGMENTS)

# The same layout after a move to the higher half: linked at 0xC01xxxxx, loaded at 0x1xxxxx.
# .data and .bss share one segment; .bss starts 0x1000 into it, past its own 0x10 bytes.
READELF_SEGMENTS_HIGH = """\
  LOAD           0x002000 0xc0101000 0x00101000 0x104f3 0x104f3 R E 0x1000
  LOAD           0x013000 0xc0116000 0x00116000 0x00018 0x01010 RW  0x1000
"""
READELF_SECTIONS_HIGH = """\
  [ 2] .text             PROGBITS        c0101000 002000 0104f3 00  AX  0   0 4096
  [ 4] .data             PROGBITS        c0116000 013000 000018 00  WA  0   0 4096
  [ 5] .bss              NOBITS          c0117000 013018 000010 00  WA  0   0 4096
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

# objdump -d -C -M intel --insn-width=16 (raw bytes padded with spaces, as objdump does).
def line(address: int, raw: str, text: str) -> str:
    return f"  {address:x}:\t{raw:<48}\t{text}"


OBJDUMP = "\n".join([
    "00101640 <kernel::kmain>:",
    line(0x101640, "83 ec 48", "sub    esp,0x48"),
    line(0x101643, "e8 28 09 00 00", "call   101f70 <kernel::serial::init>"),
    line(0x101648, "81 7c 24 4c 02 b0 ad 2b", "cmp    DWORD PTR [esp+0x4c],0x2badb002"),
    line(0x101650, "0f 85 a7 00 00 00", "jne    1016fd <kernel::kmain+0xbd>"),
    line(0x101656, "e9 85 03 00 00", "jmp    1019e0 <kernel::halt_forever>"),
    line(0x10165b, "ff 50 0c", "call   DWORD PTR [eax+0xc]"),
    line(0x10165e, "c7 05 78 56 34 12 44 33 22 11", "mov    DWORD PTR ds:0x12345678,0x11223344"),
    line(0x101668, "e8 13 09 00 00", "call   101f80 <core::panicking::panic_fmt>"),
    "",
    "001019bd <_start>:",
    line(0x1019bd, "bc 00 b0 11 00", "mov    esp,0x11b000"),
    line(0x1019c2, "e8 79 fc ff ff", "call   101640 <kernel::kmain>"),
    line(0x1019c7, "fa", "cli"),
    line(0x1019c8, "f4", "hlt"),
    line(0x1019c9, "eb fc", "jmp    1019c7 <_start+0xa>"),
    line(0x1019cb, "cc", "int3"),
    line(0x1019cc, "cc", "int3"),
    "",
    "00101f70 <kernel::serial::init>:",
    line(0x101f70, "c3", "ret"),
    "",
    # Two instances of one generic function: objdump -C prints the same name for both.
    "00101f80 <core::panicking::panic_fmt>:",
    line(0x101f80, "e8 0b 00 00 00", "call   101f90 <<&T as core::fmt::Debug>::fmt>"),
    "00101f90 <<&T as core::fmt::Debug>::fmt>:",
    line(0x101f90, "c3", "ret"),
    "00101fa0 <<&T as core::fmt::Debug>::fmt>:",
    line(0x101fa0, "e8 cb ff ff ff", "call   101f70 <kernel::serial::init>"),
    "",
])


class Sections(unittest.TestCase):
    def test_allocated_sections_only(self) -> None:
        sections = elfinfo.parse_sections(READELF_SECTIONS, LOADS)
        self.assertEqual([s["name"] for s in sections], [".multiboot", ".text", ".rodata", ".data", ".bss"])
        text = sections[1]
        self.assertEqual((text["vma"], text["lma"], text["size"], text["flags"]), (0x101000, 0x101000, 0x104F3, "AX"))

    def test_lma_differs_after_higher_half(self) -> None:
        text, data, bss = elfinfo.parse_sections(READELF_SECTIONS_HIGH,
                                                 elfinfo.parse_loads(READELF_SEGMENTS_HIGH))
        self.assertEqual((text["vma"], text["lma"]), (0xC0101000, 0x00101000))
        self.assertEqual(data["lma"], 0x00116000)
        # Not first in its segment, and further in than its own size: found by the segment's MemSiz.
        self.assertEqual(bss["lma"], 0x00117000)

    def test_code_sections_get_their_bytes(self) -> None:
        sections = elfinfo.parse_sections(READELF_SECTIONS, LOADS)
        data = bytes(range(256)) * 0x200  # a fake file, long enough for .text
        elfinfo.add_code_bytes(sections, data)
        text = sections[1]
        self.assertEqual(len(text["bytes"]), 2 * text["size"])
        self.assertEqual(text["bytes"][:4], data[0x2000:0x2002].hex())
        self.assertEqual([s["name"] for s in sections if "bytes" in s], [".text"])

    def test_loads_keep_memory_size(self) -> None:
        self.assertEqual(elfinfo.parse_loads(READELF_SEGMENTS_HIGH)[1]["memsz"], 0x1010)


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

    def test_indirect_call_is_marked(self) -> None:
        indirect = self.functions["kernel::kmain"]["instructions"][5]
        self.assertEqual((indirect["kind"], indirect.get("indirect")), ("call", True))
        self.assertNotIn("target", indirect)
        self.assertNotIn("indirect", self.functions["kernel::kmain"]["instructions"][1])

    def test_int3_padding_is_dropped(self) -> None:
        start = self.functions["_start"]["instructions"]
        self.assertEqual([i["text"].split()[0] for i in start], ["mov", "call", "cli", "hlt", "jmp"])

    def test_lengths_from_raw_bytes(self) -> None:
        start = self.functions["_start"]["instructions"]
        self.assertEqual([i["length"] for i in start], [5, 5, 1, 1, 2])
        # Longer than objdump's default 7 bytes per line.
        self.assertEqual(self.functions["kernel::kmain"]["instructions"][6]["length"], 10)

    def test_call_graph_with_tail_jump(self) -> None:
        functions = elfinfo.parse_disassembly(OBJDUMP)
        functions.append({"name": "kernel::halt_forever", "address": 0x1019E0, "instructions": []})
        graph = elfinfo.call_graph(functions, 0x1019BD)
        self.assertEqual(graph[0x1019BD], [0x101640])
        # call, tail jmp to another function's start, call; not the local jne, the indirect call
        # or the jmp inside _start
        self.assertEqual(graph[0x101640], [0x101F70, 0x1019E0, 0x101F80])

    def test_call_graph_keeps_same_named_functions_apart(self) -> None:
        graph = elfinfo.call_graph(elfinfo.parse_disassembly(OBJDUMP), 0x1019BD)
        self.assertEqual(graph[0x101F80], [0x101F90])
        self.assertEqual(graph[0x101F90], [])
        self.assertNotIn(0x101FA0, graph)  # the other instance is not reachable


class Paths(unittest.TestCase):
    def test_inside_repo_is_relative(self) -> None:
        self.assertEqual(elfinfo.display_path(elfinfo.ROOT / "target/x/kernel"), "target/x/kernel")

    def test_outside_repo_is_name_only(self) -> None:
        self.assertEqual(elfinfo.display_path(Path("/home/someone/k.elf")), "k.elf")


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

    def test_paths_carry_no_home_directory(self) -> None:
        self.assertEqual(self.info["kernel"]["path"], "target/i486-os/debug/kernel")
        self.assertEqual(self.info["kernel"]["crate"], "kernel")

    def test_lengths_tile_each_function(self) -> None:
        for function in self.info["functions"]:
            instructions = function["instructions"]
            for this, following in zip(instructions, instructions[1:]):
                self.assertEqual(this["address"] + this["length"], following["address"],
                                 (function["name"], this))

    def test_sha256_is_of_the_kernel_file(self) -> None:
        import hashlib
        expected = hashlib.sha256(elfinfo.DEFAULT_KERNEL.read_bytes()).hexdigest()
        self.assertEqual(self.info["kernel"]["sha256"], expected)

    def test_entry_is_start(self) -> None:
        start = next(f for f in self.info["functions"] if f["name"] == "_start")
        self.assertEqual(self.info["kernel"]["entry"], start["address"])

    def test_boot_chain(self) -> None:
        graph = self.info["call_graph"]
        address = {f["name"]: f["address"] for f in self.info["functions"]}
        # _start (low) jumps to _start_high through a register; elfinfo adds that edge.
        self.assertEqual(graph[self.info["kernel"]["entry"]], [address["_start_high"]])
        self.assertEqual(graph[address["_start_high"]], [address["kernel::kmain"]])
        for callee in ("kernel::serial::init", "kernel::vga::init", "kernel::console::_print"):
            self.assertIn(address[callee], graph[address["kernel::kmain"]])

    def test_multiboot_header_first(self) -> None:
        self.assertTrue(self.info["multiboot"]["valid"])
        self.assertEqual(self.info["multiboot"]["address"], self.info["kernel_ranges"][0]["start"])

    def test_instruction_bytes_come_from_text(self) -> None:
        text = next(s for s in self.info["sections"] if s["name"] == ".text")
        self.assertEqual(len(text["bytes"]), 2 * text["size"])
        start = next(f for f in self.info["functions"] if f["name"] == "_start_high")["instructions"][0]
        offset = start["address"] - text["vma"]
        # mov esp, boot_stack_top: opcode BC, then the 4-byte address.
        self.assertEqual(start["text"].split()[0], "mov")
        self.assertEqual(text["bytes"][2 * offset:2 * (offset + start["length"])][:2], "bc")
        self.assertEqual(start["length"], 5)

    def test_every_instruction_has_a_length(self) -> None:
        for function in self.info["functions"]:
            for instruction in function["instructions"]:
                self.assertIsInstance(instruction["length"], int, (function["name"], instruction))


if __name__ == "__main__":
    unittest.main()
