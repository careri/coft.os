#!/usr/bin/env python3
"""Check that a kernel ELF is what Multiboot and a 486 expect.

    tools/check_elf.py [path/to/kernel]     (default: target/i486-os/debug/kernel)
    tools/check_elf.py --user PROGRAM...    user programs (step 12)

Checks:
  * 32-bit x86 executable (ELF32, Intel 80386, type EXEC)
  * the first load segment starts at physical 1 MiB (0x100000)
  * the entry point is the `_start` symbol
  * the higher half (step 9): low load segments (.multiboot, .boot) run where they load, and one
    of them holds the entry point; every high one is linked at its load address + 0xC0000000
  * a valid Multiboot 1 header: in the first 8 KiB, 4-byte aligned, checksum correct
  * no instructions a 486 lacks (Pentium and later, MMX/SSE) and no x87 FPU use (soft float)

With --user, each file is a user program instead: ELF32 i386 executable, entry `_start`, every
LOAD segment inside the program window 0x00400000-0x00800000 (the kernel's ELF loader refuses
anything else), and the same 486 check.

QEMU's -cpu 486 does not trap all of these instructions (rdtsc, cpuid, MMX, x87 and long nop
run fine), so this static check is the only reliable one. run.py runs it before every boot.

Exits 0 if all checks pass, 1 if a check fails, 2 if the file or a tool is missing.
"""

import re
import struct
import subprocess
import sys
from pathlib import Path

DEFAULT_KERNEL = Path(__file__).resolve().parent.parent / "target/i486-os/debug/kernel"
LOAD_ADDRESS = 0x100000
KERNEL_BASE = 0xC0000000  # kernel/linker.ld
MULTIBOOT_MAGIC = 0x1BADB002
MULTIBOOT_SEARCH = 8192
PROGRAM_START, PROGRAM_END = 0x00400000, 0x00800000  # kernel/src/elf.rs

# Mnemonics a 486 does not have (Pentium and later, MMX/SSE housekeeping, AMD extensions).
# `tzcnt` is deliberately missing: it is encoded as `rep bsf` (F3 0F BC). A 486 ignores the `rep`
# prefix and runs `bsf`, which gives the same result for any non-zero input, and LLVM only emits
# it (for `trailing_zeros`) where the input cannot be zero. `lzcnt` (`rep bsr`) is different: `bsr`
# returns the index of the highest set bit, not the count of leading zeros, so it stays banned.
POST_486 = re.compile(
    r"^(cmov\w+|cmpxchg8b|cmpxchg16b|rdtsc|rdtscp|rdpmc|rdmsr|wrmsr|cpuid|sysenter|sysexit"
    r"|syscall|sysret|fcomi\w*|fucomi\w*|fcmov\w+|fxsave|fxrstor|emms|femms|prefetch\w*"
    r"|lfence|sfence|mfence|clflush\w*|movnti"
    r"|popcnt|lzcnt|movbe|endbr32|endbr64|rdrand|rdseed|xgetbv|xsetbv|xsave\w*|xrstor\w*)$"
)
SIMD_REGISTERS = re.compile(r"\b(xmm\d+|ymm\d+|mm\d)\b")
# x87 FPU instructions all start with "f" (fld, fstp, fadd, ...); soft float must never emit them.
X87 = re.compile(r"^f[a-z0-9]+$")
# Prefixes objdump prints before the mnemonic.
PREFIXES = {"lock", "rep", "repe", "repz", "repne", "repnz", "data16", "addr16", "addr32",
            "cs", "ds", "es", "fs", "gs", "ss", "bnd", "notrack"}
# A disassembly line: "  100002:\tnop    DWORD PTR [eax+0x0]" (address, tab, instruction).
INSTRUCTION = re.compile(r"^\s*[0-9a-f]+:\s+(.*)$")


class ToolMissing(Exception):
    pass


def run(*cmd: str) -> str:
    try:
        return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    except FileNotFoundError as error:
        raise ToolMissing(f"{cmd[0]} not found (apt install binutils)") from error
    except subprocess.CalledProcessError as error:
        raise ToolMissing(f"{' '.join(cmd)} failed: {error.stderr.strip()}") from error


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


def higher_half_errors(loads: list[tuple[int, int, int]], entry: int) -> list[str]:
    """`loads`: (virtual address, physical address, memory size) per LOAD segment, in file order."""
    if not loads:
        return ["no LOAD segment"]
    errors = []
    low = [(vaddr, size) for vaddr, _, size in loads if vaddr < KERNEL_BASE]
    for vaddr, paddr, _ in loads:
        if vaddr < KERNEL_BASE and vaddr != paddr:
            errors.append(f"low LOAD segment linked at {vaddr:#x} but loaded at {paddr:#x}: it runs before paging")
        if vaddr >= KERNEL_BASE and vaddr != paddr + KERNEL_BASE:
            errors.append(f"LOAD segment at {vaddr:#x} loads at {paddr:#x}, expected {vaddr - KERNEL_BASE:#x}")
    if not any(vaddr <= entry < vaddr + size for vaddr, size in low):
        errors.append(f"entry point {entry:#x} not in a low LOAD segment (it runs before paging)")
    return errors


def check_higher_half(kernel: Path) -> list[str]:
    segments = run("readelf", "-lW", str(kernel))
    loads = [(int(v, 16), int(p, 16), int(m, 16)) for v, p, m in re.findall(
        r"^\s*LOAD\s+0x[0-9a-f]+\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+0x[0-9a-f]+\s+0x([0-9a-f]+)", segments, re.M)]
    header = run("readelf", "-h", str(kernel))
    entry = int(re.search(r"Entry point address:\s+0x([0-9a-f]+)", header).group(1), 16)
    return higher_half_errors(loads, entry)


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


def window_errors(loads: list[tuple[int, int]]) -> list[str]:
    """`loads`: (virtual address, memory size) per LOAD segment."""
    if not loads:
        return ["no LOAD segment"]
    return [f"LOAD segment {vaddr:#x}-{vaddr + size:#x} outside {PROGRAM_START:#x}-{PROGRAM_END:#x}"
            for vaddr, size in loads if vaddr < PROGRAM_START or vaddr + size > PROGRAM_END]


def check_window(program: Path) -> list[str]:
    segments = run("readelf", "-lW", str(program))
    loads = [(int(v, 16), int(m, 16)) for v, m in re.findall(
        r"^\s*LOAD\s+0x[0-9a-f]+\s+0x([0-9a-f]+)\s+0x[0-9a-f]+\s+0x[0-9a-f]+\s+0x([0-9a-f]+)", segments, re.M)]
    return window_errors(loads)


def check_multiboot(kernel: Path) -> list[str]:
    """The loader scans the first 8 KiB of the file, at 4-byte steps, for magic/flags/checksum."""
    data = kernel.read_bytes()[:MULTIBOOT_SEARCH]
    for offset in range(0, len(data) - 11, 4):
        magic, flags, checksum = struct.unpack_from("<III", data, offset)
        if magic == MULTIBOOT_MAGIC:
            if (magic + flags + checksum) & 0xFFFFFFFF != 0:
                return [f"header at file offset {offset:#x}: magic + flags + checksum != 0"]
            return []
    return [f"no Multiboot magic {MULTIBOOT_MAGIC:#x} at a 4-byte aligned offset in the first 8 KiB"]


def split_instruction(text: str) -> tuple[str, str]:
    """'lock cmpxchg8b QWORD PTR [eax]' -> ('cmpxchg8b', 'QWORD PTR [eax]')."""
    words = text.split()
    while words and words[0] in PREFIXES:
        words.pop(0)
    if not words:
        return "", ""
    return words[0], " ".join(words[1:])


def bad_instruction(text: str) -> str | None:
    """Why this instruction can't be in the kernel, or None if it is fine."""
    mnemonic, operands = split_instruction(text)
    # A call or jump operand holds a symbol name, which may look like a mnemonic; ignore it.
    if mnemonic.startswith(("call", "j")):
        return None
    if POST_486.match(mnemonic):
        return "not a 486 instruction"
    if mnemonic == "nop" and operands:
        return "long nop (0F 1F) is Pentium Pro and later"
    if SIMD_REGISTERS.search(operands):
        return "MMX/SSE register"
    if X87.match(mnemonic):
        return "x87 FPU instruction (soft float expected)"
    return None


def check_instructions(kernel: Path) -> list[str]:
    disassembly = run("objdump", "-d", "--no-show-raw-insn", "-M", "intel", str(kernel))
    errors = []
    for line in disassembly.splitlines():
        match = INSTRUCTION.match(line)
        if match:
            reason = bad_instruction(match.group(1))
            if reason:
                errors.append(f"{reason}: {line.strip()}")
    return errors


KERNEL_CHECKS = {
    "ELF32 i386 executable": check_header,
    f"loaded at {LOAD_ADDRESS:#x}": check_load_address,
    "entry point is _start": check_entry,
    "higher half: low boot segment, the rest at +0xC0000000": check_higher_half,
    "Multiboot 1 header": check_multiboot,
    "486 instructions only, no FPU": check_instructions,
}

USER_CHECKS = {
    "ELF32 i386 executable": check_header,
    "entry point is _start": check_entry,
    f"loaded inside {PROGRAM_START:#x}-{PROGRAM_END:#x}": check_window,
    "486 instructions only, no FPU": check_instructions,
}


def run_checks(path: Path, checks: dict, prefix: str = "") -> int:
    """Print one line per check. Returns 0 if all pass, 1 if one fails, 2 if a tool is missing."""
    failed = False
    for name, check in checks.items():
        try:
            errors = check(path)
        except ToolMissing as error:
            print(f"check_elf.py: {error}", file=sys.stderr)
            return 2
        print(f"{'FAIL' if errors else 'ok  '}  {prefix}{name}")
        for error in errors[:10]:
            print(f"        {error}")
        failed |= bool(errors)
    return 1 if failed else 0


def main() -> int:
    args = sys.argv[1:]
    user = bool(args) and args[0] == "--user"
    paths = [Path(arg) for arg in args[1:]] if user else [Path(args[0]) if args else DEFAULT_KERNEL]
    if user and not paths:
        print("check_elf.py: --user needs at least one program", file=sys.stderr)
        return 2
    for path in paths:
        if not path.is_file():
            print(f"check_elf.py: no such file: {path}", file=sys.stderr)
            return 2
    result = 0
    for path in paths:
        code = run_checks(path, USER_CHECKS if user else KERNEL_CHECKS, f"{path.name}: " if user else "")
        if code == 2:
            return 2
        result = max(result, code)
    return result


if __name__ == "__main__":
    sys.exit(main())
