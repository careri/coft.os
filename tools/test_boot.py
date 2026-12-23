#!/usr/bin/env python3
"""Boot test: QEMU loads the kernel via Multiboot and `kmain` runs with the right arguments.

    tools/test_boot.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Starts QEMU paused with its gdb stub, lets gdb run to a breakpoint in `kmain`, and checks:
  * the breakpoint is reached (the Multiboot header was found and `_start` called `kmain`);
    otherwise the stop reason is shown (e.g. "triple fault at 0x...")
  * magic == 0x2BADB002 (a Multiboot 1 loader started us)
  * multiboot_info is a non-zero address inside RAM
  * ESP lies inside the boot stack

Needs a debug build (for the argument names). Exits 0 if all checks pass, 1 if a check fails,
2 if the kernel, a symbol or a tool is missing.
"""

import re
import subprocess
import sys

from qemu_session import QemuSession, SetupError, kernel_path, main_wrapper, require_tools

BOOTLOADER_MAGIC = 0x2BADB002
RAM_SIZE = 32 * 1024 * 1024  # matches run.py's -m 32M


def symbol(kernel, name: str) -> int:
    symbols = subprocess.run(["nm", str(kernel)], check=True, capture_output=True, text=True).stdout
    match = re.search(rf"^([0-9a-f]+) \w {name}$", symbols, re.M)
    if not match:
        raise SetupError(f"kernel has no {name} symbol")
    return int(match.group(1), 16)


def value(output: str, name: str) -> int | None:
    match = re.search(rf"^{name}=0x([0-9a-f]+)$", output, re.M)
    return int(match.group(1), 16) if match else None


def test() -> int:
    kernel = kernel_path(sys.argv)
    require_tools("nm")
    stack_bottom = symbol(kernel, "boot_stack_bottom")
    stack_top = symbol(kernel, "boot_stack_top")

    with QemuSession(kernel) as session:
        result = session.run_gdb([
            "break kernel::kmain",
            "continue",
            'printf "magic=0x%x\\n", magic',
            'printf "info=0x%x\\n", multiboot_info',
            'printf "esp=0x%x\\n", $esp',
        ])
    result.require_breakpoint()
    print("ok    kmain reached")

    magic, info, esp = (value(result.output, name) for name in ("magic", "info", "esp"))
    checks = {
        f"magic == {BOOTLOADER_MAGIC:#x}": magic == BOOTLOADER_MAGIC,
        "multiboot_info points into RAM": info is not None and 0 < info < RAM_SIZE,
        "ESP inside the boot stack": esp is not None and stack_bottom <= esp < stack_top,
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    print(f"      magic={magic and hex(magic)} info={info and hex(info)} esp={esp and hex(esp)}"
          f" stack={stack_bottom:#x}..{stack_top:#x}")
    if not all(checks.values()):
        print(result.output)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
