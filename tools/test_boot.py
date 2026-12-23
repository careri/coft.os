#!/usr/bin/env python3
"""Boot test: QEMU loads the kernel via Multiboot and `kmain` runs with the right arguments.

    tools/test_boot.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Starts QEMU paused with its gdb stub, lets gdb run to a breakpoint in `kmain`, and checks:
  * the breakpoint is reached (the Multiboot header was found and `_start` called `kmain`)
  * magic == 0x2BADB002 (a Multiboot 1 loader started us)
  * multiboot_info is a non-zero address inside RAM
  * ESP lies inside the boot stack

Needs a debug build (for the argument names). Exits 0 if all checks pass, 1 if a check fails,
2 if the kernel, a symbol or a tool is missing.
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
BOOTLOADER_MAGIC = 0x2BADB002
RAM_SIZE = 32 * 1024 * 1024  # matches run.py's -m 32M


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


def symbol(kernel: Path, name: str) -> int | None:
    symbols = subprocess.run(["nm", str(kernel)], check=True, capture_output=True, text=True).stdout
    match = re.search(rf"^([0-9a-f]+) \w {name}$", symbols, re.M)
    return int(match.group(1), 16) if match else None


def run_gdb(kernel: Path) -> str:
    commands = [
        "set confirm off",
        "set pagination off",
        f"target remote 127.0.0.1:{GDB_PORT}",
        "break kernel::kmain",
        "continue",
        'printf "magic=0x%x\\n", magic',
        'printf "info=0x%x\\n", multiboot_info',
        'printf "esp=0x%x\\n", $esp',
        "kill",
    ]
    args = ["gdb", "-batch", "-nx", str(kernel)]
    for command in commands:
        args += ["-ex", command]
    return subprocess.run(args, capture_output=True, text=True, timeout=GDB_TIMEOUT).stdout


def value(output: str, name: str) -> int | None:
    match = re.search(rf"^{name}=0x([0-9a-f]+)$", output, re.M)
    return int(match.group(1), 16) if match else None


def main() -> int:
    kernel = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_KERNEL
    if not kernel.is_file():
        print(f"test_boot.py: no such file: {kernel}", file=sys.stderr)
        return 2
    for tool in ("gdb", "nm", "qemu-system-i386"):
        if not shutil.which(tool):
            print(f"test_boot.py: {tool} not found", file=sys.stderr)
            return 2
    stack_bottom = symbol(kernel, "boot_stack_bottom")
    stack_top = symbol(kernel, "boot_stack_top")
    if stack_bottom is None or stack_top is None:
        print("test_boot.py: kernel has no boot_stack_bottom/boot_stack_top symbols", file=sys.stderr)
        return 2
    if port_open(GDB_PORT):
        print(f"FAIL  port {GDB_PORT} is already in use (another QEMU running?)")
        return 1

    # run.py replaces itself with QEMU (exec), so this Popen is QEMU and terminate() stops it.
    qemu = subprocess.Popen(
        [str(ROOT / "run.py"), str(kernel), "--headless", "--gdb"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
    )
    try:
        if not wait_for_port(GDB_PORT, qemu, timeout=10):
            print("FAIL  QEMU gdb stub did not start")
            if qemu.poll() is not None:
                print(qemu.stderr.read())
            return 1
        try:
            output = run_gdb(kernel)
        except subprocess.TimeoutExpired:
            print(f"FAIL  gdb did not finish within {GDB_TIMEOUT} s")
            return 1
    finally:
        qemu.terminate()
        try:
            qemu.wait(timeout=5)
        except subprocess.TimeoutExpired:
            qemu.kill()

    magic, info, esp = value(output, "magic"), value(output, "info"), value(output, "esp")
    checks = {
        "kmain reached": magic is not None,
        f"magic == {BOOTLOADER_MAGIC:#x}": magic == BOOTLOADER_MAGIC,
        "multiboot_info points into RAM": info is not None and 0 < info < RAM_SIZE,
        "ESP inside the boot stack": esp is not None and stack_bottom <= esp < stack_top,
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    print(f"      magic={magic and hex(magic)} info={info and hex(info)} esp={esp and hex(esp)}"
          f" stack={stack_bottom:#x}..{stack_top:#x}")
    if not all(checks.values()):
        print(output)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
