#!/usr/bin/env python3
"""Boot test: QEMU loads the kernel via Multiboot and `kmain` runs with the right arguments.

    tools/test_boot.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Starts QEMU paused with its gdb stub, lets gdb run to a breakpoint in `kmain`, and checks:
  * the breakpoint is reached (the Multiboot header was found and `_start` called `kmain`);
    otherwise the stop reason is shown (e.g. "triple fault at 0x...")
  * magic == 0x2BADB002 (a Multiboot 1 loader started us)
  * multiboot_info is a non-zero address inside RAM
  * ESP lies inside the boot stack
  * at `halt_forever`, after `kmain` loaded our GDT (step 5): the GDTR (QEMU's `info registers`)
    holds the address of `kernel::gdt::GDT` and limit 55; CS = 0x08 and DS, ES, FS, GS, SS = 0x10.
    QEMU's loader uses the same selector numbers, so only the GDTR shows the switch; the loader's
    GDTR and selectors, read at `kmain`, are printed for comparison

Needs a debug build (for the argument names). Exits 0 if all checks pass, 1 if a check fails,
2 if the kernel, a symbol or a tool is missing.
"""

import re
import subprocess
import sys

from qemu_session import QemuSession, SetupError, kernel_path, main_wrapper, require_tools

BOOTLOADER_MAGIC = 0x2BADB002
KERNEL_CODE, KERNEL_DATA = 0x08, 0x10  # kernel/src/gdt.rs
DATA_REGISTERS = ("ds", "es", "fs", "gs", "ss")
RAM_SIZE = 32 * 1024 * 1024  # matches run.py's -m 32M


def symbol(kernel, name: str) -> int:
    symbols = subprocess.run(["nm", str(kernel)], check=True, capture_output=True, text=True).stdout
    match = re.search(rf"^([0-9a-f]+) \w {name}$", symbols, re.M)
    if not match:
        raise SetupError(f"kernel has no {name} symbol")
    return int(match.group(1), 16)


def mangled_symbol(kernel, path: str) -> int:
    """Address of a Rust static, e.g. kernel::gdt::GDT. Its symbol is mangled, with the path as
    length-prefixed parts: v0 `_RNvNtCs<hash>_6kernel3gdt3GDT`, legacy `_ZN6kernel3gdt3GDT17h<hash>E`."""
    symbols = subprocess.run(["nm", str(kernel)], check=True, capture_output=True, text=True).stdout
    mangled = "".join(f"{len(part)}{part}" for part in path.split("::"))
    match = re.search(rf"^([0-9a-f]+) \w _(?:R\w*_|ZN){mangled}(?:17h[0-9a-f]{{16}}E)?$", symbols, re.M)
    if not match:
        raise SetupError(f"kernel has no {path} symbol")
    return int(match.group(1), 16)


def gdtrs(output: str) -> list[tuple[int, int]]:
    """Base and limit of each `GDT=` line of `monitor info registers`, in order. gdb prints the
    monitor's answers after its own output, so they cannot be matched to the printed labels."""
    return [(int(base, 16), int(limit, 16)) for base, limit in
            re.findall(r"^GDT=\s*([0-9a-f]+) ([0-9a-f]+)$", output, re.M)]


def value(output: str, name: str) -> int | None:
    match = re.search(rf"^{name}=0x([0-9a-f]+)$", output, re.M)
    return int(match.group(1), 16) if match else None


def test() -> int:
    kernel = kernel_path(sys.argv)
    require_tools("nm")
    stack_bottom = symbol(kernel, "boot_stack_bottom")
    stack_top = symbol(kernel, "boot_stack_top")
    gdt = mangled_symbol(kernel, "kernel::gdt::GDT")

    with QemuSession(kernel) as session:
        result = session.run_gdb([
            "break kernel::kmain",
            "continue",
            'printf "magic=0x%x\\n", magic',
            'printf "info=0x%x\\n", multiboot_info',
            'printf "esp=0x%x\\n", $esp',
            'printf "loader_cs=0x%x\\nloader_ds=0x%x\\n", $cs, $ds',
            "monitor info registers",
            "break kernel::halt_forever",
            "continue",
            "monitor info registers",
            *(f'printf "{name}=0x%x\\n", ${name}' for name in ("cs", *DATA_REGISTERS)),
        ])
    result.require_breakpoint()
    print("ok    kmain reached")

    magic, info, esp = (value(result.output, name) for name in ("magic", "info", "esp"))
    checks = {
        f"magic == {BOOTLOADER_MAGIC:#x}": magic == BOOTLOADER_MAGIC,
        "multiboot_info points into RAM": info is not None and 0 < info < RAM_SIZE,
        "ESP inside the boot stack": esp is not None and stack_bottom <= esp < stack_top,
        f"GDTR == {gdt:#x} (kernel::gdt::GDT), limit 55": gdtrs(result.output)[1:2] == [(gdt, 55)],
        f"CS == {KERNEL_CODE:#x} at halt_forever": value(result.output, "cs") == KERNEL_CODE,
        f"DS, ES, FS, GS, SS == {KERNEL_DATA:#x}":
            all(value(result.output, name) == KERNEL_DATA for name in DATA_REGISTERS),
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    print(f"      magic={magic and hex(magic)} info={info and hex(info)} esp={esp and hex(esp)}"
          f" stack={stack_bottom:#x}..{stack_top:#x}")
    loader_cs, loader_ds = value(result.output, "loader_cs"), value(result.output, "loader_ds")
    loader_gdtr, our_gdtr = (gdtrs(result.output) + [None, None])[:2]
    print(f"      loader: CS={loader_cs and hex(loader_cs)} DS={loader_ds and hex(loader_ds)}"
          f" GDTR={loader_gdtr and tuple(map(hex, loader_gdtr))}; ours: GDTR={our_gdtr and tuple(map(hex, our_gdtr))}")
    if not all(checks.values()):
        print(result.output)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
