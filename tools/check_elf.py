#!/usr/bin/env python3
"""Check that a kernel ELF is what Multiboot and a 486 expect.

    tools/check_elf.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Checks:
  * 32-bit x86 executable (ELF32, Intel 80386, type EXEC)
  * the first load segment starts at physical 1 MiB (0x100000)
  * the entry point is the `_start` symbol
  * no instructions a 486 lacks (Pentium and later, MMX/SSE) and no x87 FPU use (soft float)

Exits 0 if all checks pass, 1 otherwise.
"""

import re
import subprocess
import sys
from pathlib import Path

DEFAULT_KERNEL = Path(__file__).resolve().parent.parent / "target/i486-os/debug/kernel"
LOAD_ADDRESS = 0x100000

# Mnemonics introduced after the 486, or belonging to MMX/SSE.
POST_486 = re.compile(r"\b(cmov\w+|cmpxchg8b|rdtsc|rdmsr|wrmsr|cpuid|sysenter|sysexit|fcomi\w*|fcmov\w+)\b")
SIMD_REGISTERS = re.compile(r"\b(xmm\d+|mm\d)\b")
# x87 FPU instructions all start with "f" (fld, fstp, fadd, ...); soft float must never emit them.
X87 = re.compile(r"^f[a-z0-9]+$")
# A disassembly line: "  100002:\thlt" (address, tab, instruction).
INSTRUCTION = re.compile(r"^\s*[0-9a-f]+:\s+(\S+)")


def run(*cmd: str) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def check_header(kernel: Path) -> list[str]:
    header = run("readelf", "-h", str(kernel))
    errors = []
    for field, expected in (("Class", "ELF32"), ("Machine", "Intel 80386"), ("Type", "EXEC")):
        match = re.search(rf"^\s*{field}:\s+(.*)$", header, re.M)
        if not match or expected not in match.group(1):
            errors.append(f"{field}: expected {expected}, got {match.group(1) if match else 'nothing'}")
    return errors


def check_load_address(kernel: Path) -> list[str]:
    segments = run("readelf", "-lW", str(kernel))
    loads = re.findall(r"^\s*LOAD\s+0x[0-9a-f]+\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)", segments, re.M)
    if not loads:
        return ["no LOAD segment"]
    physical = int(loads[0][1], 16)
    if physical != LOAD_ADDRESS:
        return [f"first LOAD segment at physical {physical:#x}, expected {LOAD_ADDRESS:#x}"]
    return []


def check_entry(kernel: Path) -> list[str]:
    header = run("readelf", "-h", str(kernel))
    entry = int(re.search(r"Entry point address:\s+0x([0-9a-f]+)", header).group(1), 16)
    symbols = run("nm", str(kernel))
    match = re.search(r"^([0-9a-f]+) T _start$", symbols, re.M)
    if not match:
        return ["no `_start` symbol"]
    start = int(match.group(1), 16)
    if entry != start:
        return [f"entry point {entry:#x} is not _start ({start:#x})"]
    return []


def check_instructions(kernel: Path) -> list[str]:
    disassembly = run("objdump", "-d", "--no-show-raw-insn", "-M", "intel", str(kernel))
    errors = []
    for line in disassembly.splitlines():
        match = INSTRUCTION.match(line)
        if not match:
            continue
        if POST_486.search(line) or SIMD_REGISTERS.search(line):
            errors.append(f"not a 486 instruction: {line.strip()}")
        elif X87.match(match.group(1)):
            errors.append(f"x87 FPU instruction (soft float expected): {line.strip()}")
    return errors


def main() -> int:
    kernel = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_KERNEL
    if not kernel.is_file():
        print(f"check_elf.py: no such file: {kernel}", file=sys.stderr)
        return 2

    checks = {
        "ELF32 i386 executable": check_header,
        f"loaded at {LOAD_ADDRESS:#x}": check_load_address,
        "entry point is _start": check_entry,
        "486 instructions only, no FPU": check_instructions,
    }
    failed = False
    for name, check in checks.items():
        errors = check(kernel)
        print(f"{'FAIL' if errors else 'ok  '}  {name}")
        for error in errors[:10]:
            print(f"        {error}")
        failed |= bool(errors)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
