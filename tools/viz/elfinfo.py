#!/usr/bin/env python3
"""Static facts about the kernel ELF, as JSON for the boot visualiser's start page.

    tools/viz/elfinfo.py [path/to/kernel] [-o out.json]   (default kernel: target/i486-os/debug/kernel)

Reads the ELF with readelf, nm and objdump (no emulator) and produces:
  * sections: name, VMA, LMA, size, flags
  * symbols: functions and data objects with address, size, kind
  * functions: per function, its instructions (address, length, text, kind, call/jump target;
    `indirect` on a call through a register or memory, whose target is known only at run time)
  * call_graph: who calls whom from the entry down, keyed by function address (names repeat:
    objdump -C drops the hash that tells two instances of a generic function apart)
  * multiboot: the decoded Multiboot 1 header
  * kernel_ranges: the low boot part (__boot_start..__boot_end, physical, runs before paging) and
    the high part (__kernel_start..__kernel_end, virtual), used to classify PCs
  * kernel_image: the whole image as loaded, physical (__boot_start to the LMA of __kernel_end)
  * regions / boot_phases: the fixed PC memory regions and boot phases, with typical numbers

Exits 0 on success, 2 if the kernel or a tool is missing or the ELF is not our kernel.
"""

import argparse
import hashlib
import json
import re
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_KERNEL = ROOT / "target/i486-os/debug/kernel"
MULTIBOOT_MAGIC = 0x1BADB002

# Fixed regions of a PC's first megabyte (and the reset vector), for the memory map.
REGIONS = [
    {"name": "IVT", "start": 0x00000, "end": 0x003FF, "kind": "bios-data",
     "about": "Real-mode interrupt vector table"},
    {"name": "BDA", "start": 0x00400, "end": 0x004FF, "kind": "bios-data",
     "about": "BIOS data area"},
    {"name": "Conventional memory", "start": 0x00500, "end": 0x9FBFF, "kind": "ram",
     "about": "Free low memory; the Multiboot info lives here"},
    {"name": "EBDA", "start": 0x9FC00, "end": 0x9FFFF, "kind": "bios-data",
     "about": "Extended BIOS data area"},
    {"name": "VGA memory", "start": 0xA0000, "end": 0xBFFFF, "kind": "device",
     "about": "Video memory; the text screen is at 0xB8000"},
    {"name": "Option ROMs", "start": 0xC0000, "end": 0xDFFFF, "kind": "rom",
     "about": "VGA BIOS, then QEMU's Multiboot loader (multiboot_dma.bin)"},
    {"name": "SeaBIOS (32-bit)", "start": 0xE0000, "end": 0xEFFFF, "kind": "rom",
     "about": "Most of the BIOS runs here, in 32-bit mode"},
    {"name": "SeaBIOS (real mode)", "start": 0xF0000, "end": 0xFFFFF, "kind": "rom",
     "about": "BIOS entry, 16-bit real mode"},
    {"name": "Reset vector", "start": 0xFFFFFFF0, "end": 0xFFFFFFFF, "kind": "rom",
     "about": "The CPU's first instruction after power-on (CS base 0xFFFF0000)"},
]

# The boot as phases. Instruction counts are typical values measured with QEMU 10.2.1
# (-cpu 486 -m 32M); the live and recorded views replace them with real ones.
BOOT_PHASES = [
    {"name": "Reset vector", "where": "0xFFFFFFF0", "instructions": 90,
     "about": "The CPU starts in 16-bit real mode at the top of the address space and jumps into the BIOS."},
    {"name": "SeaBIOS, real mode", "where": "0xF0000-0xFFFFF", "instructions": 30753,
     "about": "BIOS entry: basic setup, then the switch to 32-bit mode."},
    {"name": "SeaBIOS, 32-bit", "where": "0xE0000-0xEFFFF and a copy near the top of RAM",
     "instructions": 5461516,
     "about": "Finds RAM and devices (PCI), sets up tables, copies itself to the top of RAM."},
    {"name": "Option ROMs", "where": "0xC0000-0xDFFFF", "instructions": 304386,
     "about": "Runs the VGA BIOS (text mode 3) and other ROMs, last QEMU's Multiboot loader."},
    {"name": "Multiboot loader", "where": "option ROM multiboot_dma.bin",
     "instructions": None,
     "about": "Copies the kernel's ELF segments to 1 MiB, builds the Multiboot info, enters "
              "protected mode with EAX = 0x2BADB002 and EBX = info address, jumps to the ELF entry."},
    {"name": "Kernel", "where": "_start", "instructions": None,
     "about": "_start sets up the stack and calls kmain."},
]


class ToolError(Exception):
    """A binutils tool is missing or failed, or the ELF lacks what the tools need."""


def run(*cmd: str) -> str:
    try:
        return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    except FileNotFoundError as error:
        raise ToolError(f"{cmd[0]} not found (apt install binutils)") from error
    except subprocess.CalledProcessError as error:
        raise ToolError(f"{' '.join(cmd)} failed: {error.stderr.strip()}") from error


# ---------------------------------------------------------------------------- parsing tool output

SECTION_LINE = re.compile(
    r"^\s*\[\s*\d+\]\s+(\S+)\s+\S+\s+([0-9a-f]{8})\s+([0-9a-f]{6,8})\s+([0-9a-f]{6,8})\s+\S+\s+(\S*)\s")
LOAD_LINE = re.compile(
    r"^\s*LOAD\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)\s+0x([0-9a-f]+)")


def parse_loads(readelf_segments: str) -> list[dict]:
    """LOAD program headers: file offset, virtual and physical address, file and memory size."""
    keys = ("offset", "vaddr", "paddr", "filesz", "memsz")
    return [dict(zip(keys, (int(value, 16) for value in match.groups())))
            for match in map(LOAD_LINE.match, readelf_segments.splitlines()) if match]


def virtual_to_load(loads: list[dict], address: int) -> int:
    """The load (physical) address of a virtual one, by the LOAD segment holding it; its end
    counts too (a symbol such as __kernel_end sits right after the last byte)."""
    for load in loads:
        if load["vaddr"] <= address <= load["vaddr"] + load["memsz"]:
            return load["paddr"] + address - load["vaddr"]
    return address


def parse_sections(readelf_sections: str, loads: list[dict]) -> list[dict]:
    """Allocated sections (those with flag A) with VMA, LMA and size."""
    sections = []
    for line in readelf_sections.splitlines():
        match = SECTION_LINE.match(line)
        if not match or "A" not in match.group(5):
            continue
        name, vma, offset, size, flags = match.groups()
        vma, offset, size = int(vma, 16), int(offset, 16), int(size, 16)
        lma = vma
        for load in loads:
            # The segment's memory size, not the section's: a section can start anywhere in it.
            if load["vaddr"] <= vma < load["vaddr"] + max(load["memsz"], 1):
                lma = load["paddr"] + (vma - load["vaddr"])
                break
        sections.append({"name": name, "vma": vma, "lma": lma, "size": size, "flags": flags,
                         "offset": offset})
    return sections


def add_code_bytes(sections: list[dict], data: bytes) -> None:
    """Gives each code section (flag X) `bytes`: its contents from the file as one hex string.
    The page slices it per instruction (address − VMA, length): smaller than a string on every
    instruction."""
    for section in sections:
        if "X" in section["flags"]:
            section["bytes"] = data[section["offset"]:section["offset"] + section["size"]].hex()


NM_LINE = re.compile(r"^([0-9a-f]{8})(?: ([0-9a-f]{8}))? (\w) (.+)$")


def parse_symbols(nm_output: str) -> list[dict]:
    """Symbols sorted by address. Missing sizes (assembly labels) are filled from the next symbol."""
    symbols = []
    for line in nm_output.splitlines():
        match = NM_LINE.match(line)
        if not match:
            continue
        address, size, kind, name = match.groups()
        kind_name = {"t": "function", "r": "rodata", "d": "data", "b": "bss"}.get(kind.lower(), "other")
        symbols.append({"name": name, "address": int(address, 16),
                        "size": int(size, 16) if size else None, "kind": kind_name,
                        "global": kind.isupper()})
    symbols.sort(key=lambda symbol: symbol["address"])
    for index, symbol in enumerate(symbols):
        if symbol["size"] is None and symbol["kind"] == "function":
            later = [s["address"] for s in symbols[index + 1:] if s["address"] > symbol["address"]]
            symbol["size"] = (later[0] - symbol["address"]) if later else 0
    return symbols


FUNCTION_HEADER = re.compile(r"^([0-9a-f]{8}) <(.+)>:$")
# objdump -d --insn-width=16: address, raw bytes (all on one line; x86 instructions are at most
# 15 bytes), then the instruction text.
INSTRUCTION_LINE = re.compile(r"^\s*([0-9a-f]+):\t((?:[0-9a-f]{2} )*[0-9a-f]{2}) *\t(.*)$")
TARGET = re.compile(r"^([0-9a-f]+) <(.+?)(?:\+0x([0-9a-f]+))?>$")


def instruction_kind(mnemonic: str) -> str:
    if mnemonic.startswith("call"):
        return "call"
    if mnemonic.startswith("ret"):
        return "ret"
    if mnemonic == "jmp":
        return "jmp"
    if mnemonic.startswith("j"):
        return "branch"
    if mnemonic == "hlt":
        return "hlt"
    if mnemonic in ("iret", "iretd"):
        return "iret"
    return "other"


def parse_disassembly(objdump_output: str) -> list[dict]:
    """Functions with their instructions, from `objdump -d --insn-width=16` (with raw bytes)."""
    functions: list[dict] = []
    for line in objdump_output.splitlines():
        header = FUNCTION_HEADER.match(line)
        if header:
            functions.append({"name": header.group(2), "address": int(header.group(1), 16),
                              "instructions": []})
            continue
        match = INSTRUCTION_LINE.match(line)
        if not match or not functions:
            continue
        address, raw, text = int(match.group(1), 16), match.group(2), match.group(3).strip()
        if text.startswith("(bad)") or not text:
            continue
        words = text.split(None, 1)
        mnemonic, operands = words[0], (words[1] if len(words) > 1 else "")
        instruction = {"address": address, "text": text, "kind": instruction_kind(mnemonic),
                       "length": len(raw.split())}
        target = TARGET.match(operands.strip())
        if target and instruction["kind"] in ("call", "jmp", "branch"):
            instruction["target"] = int(target.group(1), 16)
            instruction["target_function"] = target.group(2)
            instruction["target_offset"] = int(target.group(3), 16) if target.group(3) else 0
        elif instruction["kind"] == "call":
            instruction["indirect"] = True
        functions[-1]["instructions"].append(instruction)
    for function in functions:
        instructions = function["instructions"]
        # The linker pads between functions with int3 (0xCC); it is not part of the function.
        while len(instructions) > 1 and instructions[-1]["text"] == "int3":
            instructions.pop()
    return functions


def call_graph(functions: list[dict], root: int, extra: dict[int, list[int]] | None = None) -> dict[int, list[int]]:
    """Direct calls and tail jumps (jmp to another function's start), reachable from address `root`.

    Keyed by function address. Indirect calls make no edge; they are marked on the instruction.
    `extra` adds edges the disassembly cannot see (the boot stub's `jmp ecx` to `_start_high`).
    """
    starts = {function["address"] for function in functions}
    edges: dict[int, list[int]] = {}
    for function in functions:
        callees = []
        for instruction in function["instructions"]:
            if "target" not in instruction:
                continue
            callee = instruction["target"] - instruction["target_offset"]
            is_call = instruction["kind"] == "call"
            is_tail = (instruction["kind"] == "jmp" and instruction["target_offset"] == 0
                       and callee != function["address"])
            if (is_call or is_tail) and callee in starts and callee not in callees:
                callees.append(callee)
        edges[function["address"]] = callees
    for caller, callees in (extra or {}).items():
        edges.setdefault(caller, [])
        edges[caller] += [callee for callee in callees if callee in starts and callee not in edges[caller]]
    reachable, pending = {}, [root]
    while pending:
        address = pending.pop()
        if address in reachable or address not in edges:
            continue
        reachable[address] = edges[address]
        pending.extend(edges[address])
    return reachable


def decode_multiboot(data: bytes, file_offset_to_address) -> dict | None:
    for offset in range(0, min(len(data), 8192) - 11, 4):
        magic, flags, checksum = struct.unpack_from("<III", data, offset)
        if magic == MULTIBOOT_MAGIC:
            return {"file_offset": offset, "address": file_offset_to_address(offset),
                    "magic": magic, "flags": flags, "checksum": checksum,
                    "valid": (magic + flags + checksum) & 0xFFFFFFFF == 0,
                    "flag_bits": {"page_align_modules": bool(flags & 1),
                                  "memory_map": bool(flags & 2),
                                  "address_fields": bool(flags & (1 << 16))}}
    return None


# ---------------------------------------------------------------------------- putting it together

def repo_head(root: Path = ROOT) -> str | None:
    """The repository's HEAD, with "-dirty" if the work tree has changes. Not necessarily the
    commit the kernel was built from: the ELF does not record that."""
    head = subprocess.run(["git", "-C", str(root), "rev-parse", "--short", "HEAD"],
                          capture_output=True, text=True).stdout.strip()
    if not head:
        return None
    status = subprocess.run(["git", "-C", str(root), "status", "--porcelain"],
                            capture_output=True, text=True).stdout
    return head + ("-dirty" if status.strip() else "")


def display_path(kernel: Path, root: Path = ROOT) -> str:
    """The kernel path relative to the repository; outside it, only the file name. The JSON ends
    up in an HTML page, which should not carry the home directory or user name."""
    try:
        return str(kernel.resolve().relative_to(root.resolve()))
    except ValueError:
        return kernel.name


def analyse(kernel: Path) -> dict:
    loads = parse_loads(run("readelf", "-lW", str(kernel)))
    sections = parse_sections(run("readelf", "-SW", str(kernel)), loads)
    symbols = parse_symbols(run("nm", "-n", "-S", "--demangle", str(kernel)))
    functions = parse_disassembly(run("objdump", "-d", "-C", "-M", "intel", "--insn-width=16",
                                      str(kernel)))
    data = kernel.read_bytes()
    add_code_bytes(sections, data)
    header = run("readelf", "-h", str(kernel))
    entry = int(re.search(r"Entry point address:\s+0x([0-9a-f]+)", header).group(1), 16)
    by_name = {symbol["name"]: symbol["address"] for symbol in symbols}
    needed = ("__boot_start", "__boot_end", "__kernel_start", "__kernel_end")
    if any(name not in by_name for name in needed):
        raise ToolError(f"{kernel}: no {'/'.join(needed)} symbols (not built with kernel/linker.ld?)")

    def file_offset_to_address(offset: int) -> int | None:
        for load in loads:
            if load["offset"] <= offset < load["offset"] + load["filesz"]:
                return load["vaddr"] + offset - load["offset"]
        return None

    return {
        # crate: the prefix of our own symbols ("kernel::..."); the binary is named after its crate.
        "kernel": {"path": display_path(kernel), "commit": repo_head(), "entry": entry,
                   "profile": kernel.parent.name, "crate": kernel.name,
                   "sha256": hashlib.sha256(data).hexdigest()},
        "kernel_ranges": [{"start": by_name["__boot_start"], "end": by_name["__boot_end"]},
                          {"start": by_name["__kernel_start"], "end": by_name["__kernel_end"]}],
        "kernel_image": {"start": by_name["__boot_start"],
                         "end": virtual_to_load(loads, by_name["__kernel_end"])},
        "sections": sections,
        "symbols": [s for s in symbols if not s["name"].startswith(("__kernel_", "__boot_"))],
        "functions": functions,
        # The boot stub reaches `_start_high` with `jmp ecx` (absolute, into the higher half).
        "call_graph": call_graph(functions, entry,
                                 {entry: [by_name["_start_high"]]} if "_start_high" in by_name else None),
        "multiboot": decode_multiboot(data, file_offset_to_address),
        "regions": REGIONS,
        "boot_phases": BOOT_PHASES,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", nargs="?", default=str(DEFAULT_KERNEL))
    parser.add_argument("-o", "--output", help="write JSON here instead of stdout")
    opts = parser.parse_args()
    kernel = Path(opts.kernel)
    if not kernel.is_file():
        print(f"elfinfo.py: no such file: {kernel}", file=sys.stderr)
        return 2
    try:
        info = analyse(kernel)
    except ToolError as error:
        print(f"elfinfo.py: {error}", file=sys.stderr)
        return 2
    text = json.dumps(info, separators=(",", ":"))
    if opts.output:
        Path(opts.output).parent.mkdir(parents=True, exist_ok=True)
        Path(opts.output).write_text(text)
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
