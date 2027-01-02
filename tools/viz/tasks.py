#!/usr/bin/env python3
"""The kernel's process view, `TASK_VIEW` (kernel/src/view.rs), read from a running QEMU.

The kernel keeps one row per task in a `#[repr(C)]` table at the symbol `TASK_VIEW` and refreshes
it every 100 ms. This module reads it with the QEMU monitor's `xp` (physical memory: the kernel is
higher-half, so its data lies at the virtual address minus 0xC0000000) and turns it into JSON rows
for the live page's Tasks panel.

Layout (all little-endian 32-bit values, then bytes):

    header  magic "TASV", version, count, row_size, rows_max, sequence      24 bytes
    row     pid, ppid, state, ticks, files, waits, flags, name[16], cwd[32] 76 bytes

Run as a script on a file with the raw bytes of the table to print the rows (for debugging).
"""

import json
import struct
import sys

SYMBOL = "TASK_VIEW"
MAGIC = 0x5653_4154
VERSION = 1
HEADER = struct.Struct("<6I")
ROW = struct.Struct("<7I16s32s")
NONE = 0xFFFF_FFFF
STATES = ("ready", "running", "blocked", "exited")
FLAG_PROCESS = 1 << 0
FLAG_CWD_CUT = 1 << 1
KERNEL_BASE = 0xC000_0000


class ViewError(ValueError):
    """The bytes are not a TASK_VIEW this module reads."""


def physical(address: int) -> int:
    """The physical address of a kernel symbol (higher-half data), or the address itself below."""
    return address - KERNEL_BASE if address >= KERNEL_BASE else address


def parse_header(data: bytes) -> tuple[int, int]:
    """(count, sequence) from the header; ViewError if it is not version 1 of the layout."""
    if len(data) < HEADER.size:
        raise ViewError(f"{len(data)} bytes, the header needs {HEADER.size}")
    magic, version, count, row_size, rows_max, sequence = HEADER.unpack_from(data)
    if magic != MAGIC:
        raise ViewError(f"bad magic {magic:#010x} (not a TASK_VIEW, or not loaded yet)")
    if version != VERSION:
        raise ViewError(f"version {version}, this viewer reads {VERSION}")
    if row_size != ROW.size:
        raise ViewError(f"rows of {row_size} bytes, expected {ROW.size}")
    if count > rows_max:
        raise ViewError(f"count {count} over rows_max {rows_max}")
    return count, sequence


def text(raw: bytes) -> str:
    return raw.split(b"\0", 1)[0].decode("utf-8", "replace")


def parse_row(data: bytes, offset: int = 0) -> dict:
    pid, ppid, state, ticks, files, waits, flags, name, cwd = ROW.unpack_from(data, offset)
    process = bool(flags & FLAG_PROCESS)
    cwd_text = text(cwd)
    if flags & FLAG_CWD_CUT:
        cwd_text = "..." + cwd_text
    return {
        "pid": pid,
        "ppid": None if ppid == NONE else ppid,
        "state": STATES[state] if state < len(STATES) else f"state {state}",
        "ticks": ticks,
        "name": text(name),
        "process": process,
        "cwd": cwd_text if process else None,
        "files": files if process else None,
        "waits": None if waits == NONE else waits,
    }


def parse(data: bytes) -> dict:
    """The whole table: {"sequence": N, "rows": [...]}. ViewError if it is short or not a view."""
    count, sequence = parse_header(data)
    need = HEADER.size + count * ROW.size
    if len(data) < need:
        raise ViewError(f"{len(data)} bytes, {count} rows need {need}")
    rows = [parse_row(data, HEADER.size + index * ROW.size) for index in range(count)]
    return {"sequence": sequence, "rows": rows}


def words_to_bytes(memory: dict[int, int], start: int, length: int) -> bytes:
    """Little-endian bytes from 32-bit values by address (the monitor's `xp /Nwx` parsed); a
    missing value is a ViewError."""
    out = bytearray()
    for address in range(start, start + length, 4):
        if address not in memory:
            raise ViewError(f"no value read at {address:#x}")
        out += struct.pack("<I", memory[address])
    return bytes(out[:length])


def read(read_words, address: int) -> dict:
    """Read the table at virtual `address` with `read_words(physical, count) -> {address: value}`
    (two reads: the header, then the rows in use)."""
    base = physical(address)
    header = words_to_bytes(read_words(base, HEADER.size // 4), base, HEADER.size)
    count, _ = parse_header(header)
    length = HEADER.size + count * ROW.size
    return parse(words_to_bytes(read_words(base, length // 4), base, length))


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__.split("\n\n")[0], file=sys.stderr)
        print("usage: tasks.py FILE_WITH_THE_TABLE_BYTES", file=sys.stderr)
        return 2
    with open(sys.argv[1], "rb") as file:
        data = file.read()
    try:
        print(json.dumps(parse(data), indent=1))
    except ViewError as error:
        print(f"tasks.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
