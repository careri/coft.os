#!/usr/bin/env python3
"""Output test: `kmain`'s greeting reaches COM1 (the terminal) and the VGA text screen.

    tools/test_output.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel in QEMU, paused, with COM1 captured. gdb runs it to `halt_forever` (reached after
`kmain` has printed) and dumps the first rows of VGA text memory at 0xB8000. Checks:
  * COM1 shows "Hello from kmain", the Multiboot info line, and the COM1-only line
  * screen row 0 shows "Hello from kmain", row 1 the Multiboot info line
  * the COM1-only line is not on screen
  * screen text uses the default attribute (light grey on black, 0x07)

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_KERNEL = ROOT / "target/i486-os/debug/kernel"
GDB_PORT = 1234
GDB_TIMEOUT = 30
VGA_BUFFER = 0xB8000
VGA_WIDTH = 80
ROWS_TO_READ = 3
DEFAULT_ATTRIBUTE = 0x07

GREETING = "Hello from kmain"
INFO_LINE = re.compile(r"Multiboot info at 0x[0-9a-f]{8}")
SERIAL_ONLY = "(this line goes to COM1 only)"


def port_open(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.2):
            return True
    except OSError:
        return False


def wait_for_port(port: int, qemu: subprocess.Popen, timeout: float) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and qemu.poll() is None:
        if port_open(port):
            return True
        time.sleep(0.1)
    return False


def run_gdb(kernel: Path) -> str:
    cells = VGA_WIDTH * ROWS_TO_READ
    commands = [
        "set confirm off",
        "set pagination off",
        f"target remote 127.0.0.1:{GDB_PORT}",
        "break kernel::halt_forever",
        "continue",
        f"x/{cells}hx {VGA_BUFFER:#x}",
        "kill",
    ]
    args = ["gdb", "-batch", "-nx", str(kernel)]
    for command in commands:
        args += ["-ex", command]
    return subprocess.run(args, capture_output=True, text=True, timeout=GDB_TIMEOUT).stdout


def screen_rows(gdb_output: str) -> list[tuple[str, set[int]]]:
    """Decode gdb's `x/Nhx` dump into rows of (text, attributes used by non-blank cells)."""
    cells = [int(word, 16) for word in re.findall(r"0x([0-9a-f]{4})\b", gdb_output.split("x/")[-1])]
    # The dump lines start with the address (8 hex digits), which the 4-digit pattern skips.
    rows = []
    for start in range(0, len(cells) - VGA_WIDTH + 1, VGA_WIDTH):
        row = cells[start:start + VGA_WIDTH]
        text = "".join(chr(cell & 0xFF) if 0x20 <= cell & 0xFF < 0x7F else "?" for cell in row)
        attributes = {cell >> 8 for cell in row if cell & 0xFF != 0x20}
        rows.append((text.rstrip(), attributes))
    return rows


def main() -> int:
    kernel = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_KERNEL
    if not kernel.is_file():
        print(f"test_output.py: no such file: {kernel}", file=sys.stderr)
        return 2
    for tool in ("gdb", "qemu-system-i386"):
        if not shutil.which(tool):
            print(f"test_output.py: {tool} not found", file=sys.stderr)
            return 2
    if port_open(GDB_PORT):
        print(f"FAIL  port {GDB_PORT} is already in use (another QEMU running?)")
        return 1

    # run.py execs QEMU, so this Popen is QEMU; its stdout is COM1 (mon:stdio).
    qemu = subprocess.Popen(
        [str(ROOT / "run.py"), str(kernel), "--headless", "--gdb"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        if not wait_for_port(GDB_PORT, qemu, timeout=10):
            print("FAIL  QEMU gdb stub did not start")
            return 1
        try:
            gdb_output = run_gdb(kernel)
        except subprocess.TimeoutExpired:
            print(f"FAIL  gdb did not finish within {GDB_TIMEOUT} s")
            return 1
    finally:
        qemu.terminate()
        try:
            serial, _ = qemu.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            qemu.kill()
            serial, _ = qemu.communicate()

    serial_lines = [line.rstrip("\r") for line in serial.splitlines()]
    rows = screen_rows(gdb_output)
    texts = [text for text, _ in rows]
    attributes = set().union(*(attrs for _, attrs in rows)) if rows else set()

    checks = {
        "COM1: greeting": GREETING in serial_lines,
        "COM1: Multiboot info line": any(INFO_LINE.fullmatch(line) for line in serial_lines),
        "COM1: COM1-only line": SERIAL_ONLY in serial_lines,
        "screen row 0: greeting": len(texts) > 0 and texts[0] == GREETING,
        "screen row 1: Multiboot info line": len(texts) > 1 and bool(INFO_LINE.fullmatch(texts[1])),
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
    return 0


if __name__ == "__main__":
    sys.exit(main())
