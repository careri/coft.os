#!/usr/bin/env python3
"""Unit tests for check_elf.py's instruction filter and Multiboot header check.

    tools/test_check_elf.py
"""

import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_elf  # noqa: E402


class BadInstruction(unittest.TestCase):
    def assert_bad(self, text: str) -> None:
        self.assertIsNotNone(check_elf.bad_instruction(text), text)

    def assert_ok(self, text: str) -> None:
        self.assertIsNone(check_elf.bad_instruction(text), text)

    def test_post_486_mnemonics(self) -> None:
        for text in ("cmovne eax,ebx", "rdtsc", "cpuid", "rdpmc", "syscall", "emms",
                     "fxsave [eax]", "prefetchnta BYTE PTR [eax]", "sfence",
                     "lock cmpxchg8b QWORD PTR [esi]", "popcnt eax,ebx", "lzcnt eax,ebx",
                     "movbe eax,DWORD PTR [ebx]", "endbr32", "rdrand eax",
                     "rdseed eax", "xgetbv"):
            self.assert_bad(text)

    def test_long_nop(self) -> None:
        self.assert_bad("nop DWORD PTR [eax+0x0]")
        self.assert_bad("nop WORD PTR cs:[eax+eax*1+0x0]")
        self.assert_ok("nop")

    def test_simd_registers(self) -> None:
        self.assert_bad("movaps xmm0,xmm1")
        self.assert_bad("movd mm0,eax")

    def test_x87(self) -> None:
        self.assert_bad("fld DWORD PTR [eax]")
        self.assert_bad("fldz")

    def test_486_instructions(self) -> None:
        for text in ("hlt", "cli", "mov eax,DWORD PTR [esp+0x4]", "lock cmpxchg DWORD PTR [ecx],edx",
                     "xadd DWORD PTR [eax],ecx", "bswap eax", "invlpg [eax]", "ud2", "pause",
                     "tzcnt ecx,edx",
                     "rep stos DWORD PTR es:[edi],eax", "int3"):
            self.assert_ok(text)

    def test_symbol_names_in_call_and_jump_operands(self) -> None:
        self.assert_ok("call 101000 <cpuid>")
        self.assert_ok("jmp 101000 <rdtsc>")
        self.assert_ok("jne 101000 <fld_helper>")


class Multiboot(unittest.TestCase):
    def check(self, data: bytes) -> list[str]:
        with tempfile.NamedTemporaryFile() as file:
            file.write(data)
            file.flush()
            return check_elf.check_multiboot(Path(file.name))

    @staticmethod
    def header(magic: int = check_elf.MULTIBOOT_MAGIC, flags: int = 3, checksum: int | None = None) -> bytes:
        if checksum is None:
            checksum = (-(magic + flags)) & 0xFFFFFFFF
        return struct.pack("<III", magic, flags, checksum)

    def test_valid_header_in_first_8_kib(self) -> None:
        self.assertEqual(self.check(b"\0" * 0x1000 + self.header()), [])

    def test_bad_checksum(self) -> None:
        self.assertTrue(self.check(b"\0" * 0x1000 + self.header(checksum=0)))

    def test_header_after_8_kib(self) -> None:
        self.assertTrue(self.check(b"\0" * 0x2000 + self.header()))

    def test_unaligned_header(self) -> None:
        self.assertTrue(self.check(b"\0" * 0x1002 + self.header()))



class HigherHalf(unittest.TestCase):
    BOOT = (0x100000, 0x100000, 0x55)

    def test_the_layout_step_9_links(self) -> None:
        header, boot = (0x100000, 0x100000, 0xC), (0x10000C, 0x10000C, 0x49)
        loads = [header, boot, (0xC0101000, 0x101000, 0x26000), (0xC012E000, 0x12E000, 0x4D000)]
        self.assertEqual(check_elf.higher_half_errors(loads, 0x10000C), [])

    def test_a_high_segment_loaded_at_its_link_address(self) -> None:
        errors = check_elf.higher_half_errors([self.BOOT, (0xC0101000, 0xC0101000, 0x1000)], 0x10000C)
        self.assertEqual(len(errors), 1)

    def test_an_entry_outside_the_boot_segment(self) -> None:
        errors = check_elf.higher_half_errors([self.BOOT, (0xC0101000, 0x101000, 0x1000)], 0xC0101000)
        self.assertIn("entry point", errors[0])

    def test_a_low_segment_that_is_not_identity(self) -> None:
        errors = check_elf.higher_half_errors([(0x100000, 0x200000, 0x55)], 0x100000)
        self.assertIn("runs before paging", errors[0])


class UserWindow(unittest.TestCase):
    def test_the_layout_user_ld_links(self) -> None:
        self.assertEqual(check_elf.window_errors([(0x400000, 0x1E0), (0x401000, 0x60)]), [])

    def test_a_segment_below_the_window(self) -> None:
        self.assertEqual(len(check_elf.window_errors([(0x3FF000, 0x10), (0x400000, 0x10)])), 1)

    def test_a_segment_past_the_window(self) -> None:
        self.assertIn("outside", check_elf.window_errors([(0x7FF000, 0x1001)])[0])

    def test_no_segment(self) -> None:
        self.assertEqual(check_elf.window_errors([]), ["no LOAD segment"])


if __name__ == "__main__":
    unittest.main()
