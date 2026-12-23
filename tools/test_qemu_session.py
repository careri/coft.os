#!/usr/bin/env python3
"""Unit tests for qemu_session.py's gdb stop-reason detection.

    tools/test_qemu_session.py

The gdb outputs are trimmed copies of real runs against QEMU 10.2.1.
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from qemu_session import GdbResult, SessionError  # noqa: E402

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


if __name__ == "__main__":
    unittest.main()
