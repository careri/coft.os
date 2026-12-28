#!/usr/bin/env python3
"""Unit tests for qemu_session.py's gdb stop-reason detection and the monitor's answers.

    tools/test_qemu_session.py

The gdb outputs are trimmed copies of real runs against QEMU 10.2.1.
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from qemu_session import GdbResult, SessionError, monitor_answer, parse_examine  # noqa: E402

BREAKPOINT = """\
0x0000fff0 in ?? ()
Breakpoint 1 at 0x101649: file kernel/src/main.rs, line 24.

Breakpoint 1, kernel::kmain (magic=732803074, multiboot_info=38144) at kernel/src/main.rs:24
24	    serial::init();
"""

# Forced with an empty IDT (lidt of a zero descriptor) followed by int3, under -no-shutdown.
TRIPLE_FAULT = """\
0x0000fff0 in ?? ()
Breakpoint 1 at 0x101649: file kernel/src/main.rs, line 24.

Breakpoint 1, kernel::kmain (magic=732803074, multiboot_info=38144) at kernel/src/main.rs:24
24	    serial::init();

Program received signal SIGQUIT, Quit.
0x0010164e in kernel::kmain (magic=732803074, multiboot_info=38144) at kernel/src/main.rs:24
24	    serial::init();
"""

TRIPLE_FAULT_BEFORE_BREAKPOINT = """\
0x0000fff0 in ?? ()
Breakpoint 1 at 0x101649: file kernel/src/main.rs, line 24.

Program received signal SIGQUIT, Quit.
0x00101004 in _start ()
"""

NOTHING = """\
0x0000fff0 in ?? ()
Breakpoint 1 at 0x101649: file kernel/src/main.rs, line 24.
"""


class StopReason(unittest.TestCase):
    def test_breakpoint(self) -> None:
        self.assertEqual(GdbResult(BREAKPOINT).stop_reason(), "breakpoint")
        GdbResult(BREAKPOINT).require_breakpoint()

    def test_triple_fault_before_breakpoint(self) -> None:
        result = GdbResult(TRIPLE_FAULT_BEFORE_BREAKPOINT)
        self.assertEqual(result.stop_reason(), "triple fault at 0x00101004 (_start ())")
        with self.assertRaisesRegex(SessionError, "triple fault at 0x00101004"):
            result.require_breakpoint()

    def test_nothing(self) -> None:
        with self.assertRaisesRegex(SessionError, "no breakpoint hit"):
            GdbResult(NOTHING).require_breakpoint()

    def test_breakpoint_then_triple_fault_counts_as_breakpoint(self) -> None:
        # The breakpoint was reached; whatever happens after it is up to the test's own checks.
        self.assertEqual(GdbResult(TRIPLE_FAULT).stop_reason(), "breakpoint")


class MonitorAnswer(unittest.TestCase):
    def test_answer_after_the_echo(self):
        received = (b"x\x1b[K\x1b[Dxp /2hx 0xb8000\x1b[K\r\n"
                    b"00000000000b8000: 0x0748 0x0765\r\n(qemu) ")
        self.assertEqual(monitor_answer(received), "00000000000b8000: 0x0748 0x0765\n")

    def test_no_answer(self):
        self.assertEqual(monitor_answer(b"sendkey a\x1b[K\r\n(qemu) "), "")


class Examine(unittest.TestCase):
    # Real gdb output: a breakpoint line, then `x/4hx 0xb8000` and `x/3xb 0xc0000`.
    OUTPUT = (
        "Breakpoint 1, 0x00101630 in kernel::halt_forever ()\n"
        "0xb8000:\t0x0748\t0x0765\t0x076c\t0x076c\n"
        "0xc0000:\t0x55\t0xaa\t0x4d\n"
    )

    def test_values_by_address(self):
        self.assertEqual(parse_examine(self.OUTPUT, 2)[0xB8002], 0x0765)
        self.assertEqual(parse_examine(self.OUTPUT, 2)[0xB8006], 0x076C)
        memory = parse_examine(self.OUTPUT, 1)
        self.assertEqual([memory[0xC0000 + i] for i in range(3)], [0x55, 0xAA, 0x4D])

    def test_symbol_in_address(self):
        self.assertEqual(parse_examine("0x100000 <__kernel_start>:\t0x02\t0xb0\n", 1), {0x100000: 2, 0x100001: 0xB0})

    def test_breakpoint_line_is_not_memory(self):
        self.assertNotIn(0x00101630, parse_examine(self.OUTPUT, 1))


if __name__ == "__main__":
    unittest.main()
