#!/usr/bin/env python3
"""Output test: `kmain`'s greeting reaches COM1 (the terminal) and the VGA text screen.

    tools/test_output.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel in QEMU, paused, with COM1 written to a file. gdb runs it to `boot_done`
(reached after `kmain` has printed) and dumps the first rows of VGA text memory, at virtual
0xC00B8000 (physical 0xB8000 through the kernel's direct map; gdb reads virtual addresses). Checks:
  * the breakpoint is reached; otherwise the stop reason is shown (e.g. "triple fault at 0x...")
  * COM1 shows "Hello from kmain", the Multiboot info line, and the COM1-only line
  * screen row 0 shows "Hello from kmain", row 1 the Multiboot info line, row 2 the RTC time
  * the RTC time on COM1 is within 10 seconds of the host's UTC clock (QEMU's RTC follows it)
  * the COM1-only line is not on screen
  * screen text uses the default attribute (light grey on black, 0x07)

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys
from datetime import datetime, timezone

from qemu_session import QemuSession, kernel_path, main_wrapper

VGA_BUFFER = 0xC00B8000  # kernel/src/vga.rs BUFFER: physical 0xB8000 in the direct map
VGA_WIDTH = 80
ROWS_TO_READ = 3
DEFAULT_ATTRIBUTE = 0x07

GREETING = "Hello from kmain"
INFO_LINE = re.compile(r"Multiboot info at 0x[0-9a-f]{8}")
SERIAL_ONLY = "(this line goes to COM1 only)"
TIME_LINE = re.compile(r"Time \(RTC, UTC\): (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)")
TIME_SLACK = 10  # seconds between the kernel's read and the host's clock after the run

# One line of gdb's `x/Nhx 0xc00b8000` dump: "0xc00b8000:\t0x0748\t0x0765 ..." (address, then cells).
DUMP_LINE = re.compile(r"^0xc00b8[0-9a-f]{3}(?: <[^>]*>)?:\s+(.*)$")


def screen_cells(gdb_output: str) -> list[int]:
    cells = []
    for line in gdb_output.splitlines():
        match = DUMP_LINE.match(line)
        if match:
            cells += [int(word, 16) for word in match.group(1).split()]
    return cells


def screen_rows(cells: list[int]) -> list[tuple[str, set[int]]]:
    """Rows of (text, attributes used by non-blank cells)."""
    rows = []
    for start in range(0, len(cells) - VGA_WIDTH + 1, VGA_WIDTH):
        row = cells[start:start + VGA_WIDTH]
        text = "".join(chr(cell & 0xFF) if 0x20 <= cell & 0xFF < 0x7F else "?" for cell in row)
        attributes = {cell >> 8 for cell in row if cell & 0xFF != 0x20}
        rows.append((text.rstrip(), attributes))
    return rows


def test() -> int:
    kernel = kernel_path(sys.argv)
    with QemuSession(kernel) as session:
        result = session.run_gdb([
            "break kernel::boot_done",
            "continue",
            f"x/{VGA_WIDTH * ROWS_TO_READ}hx {VGA_BUFFER:#x}",
        ])
        serial = session.serial_output()
    host_now = datetime.now(timezone.utc)
    result.require_breakpoint()
    print("ok    boot_done reached")

    serial_lines = serial.splitlines()
    rows = screen_rows(screen_cells(result.output))
    texts = [text for text, _ in rows]
    attributes = set().union(*(attrs for _, attrs in rows)) if rows else set()

    times = [m for m in map(TIME_LINE.fullmatch, serial_lines) if m]
    kernel_now = (datetime.strptime(times[0].group(1), "%Y-%m-%d %H:%M:%S").replace(tzinfo=timezone.utc)
                  if times else None)

    checks = {
        "COM1: greeting": GREETING in serial_lines,
        "COM1: Multiboot info line": any(INFO_LINE.fullmatch(line) for line in serial_lines),
        "COM1: COM1-only line": SERIAL_ONLY in serial_lines,
        f"screen: {ROWS_TO_READ} rows read": len(rows) == ROWS_TO_READ,
        "screen row 0: greeting": len(texts) > 0 and texts[0] == GREETING,
        "screen row 1: Multiboot info line": len(texts) > 1 and bool(INFO_LINE.fullmatch(texts[1])),
        "COM1: RTC time line": kernel_now is not None,
        f"COM1: RTC time within {TIME_SLACK} s of the host (UTC)":
            kernel_now is not None and abs((host_now - kernel_now).total_seconds()) <= TIME_SLACK,
        "screen row 2: RTC time line": len(texts) > 2 and bool(TIME_LINE.fullmatch(texts[2])),
        "screen: no COM1-only line": not any(SERIAL_ONLY in text for text in texts),
        f"screen: attribute {DEFAULT_ATTRIBUTE:#04x}": attributes == {DEFAULT_ATTRIBUTE},
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    if not all(checks.values()):
        print("--- COM1 ---")
        print(serial)
        print("--- screen ---")
        for text, attrs in rows:
            print(f"{text!r} {sorted(hex(a) for a in attrs)}")
        return 1
    print(f"      RTC {kernel_now:%F %T}, host {host_now:%F %T} UTC")
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
