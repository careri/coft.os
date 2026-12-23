# `tools/viz/elfinfo.py`: static facts from the kernel ELF

[`tools/viz/elfinfo.py`](../../tools/viz/elfinfo.py) reads the built kernel with `readelf`, `nm`
and `objdump` (no emulator) and writes the JSON the visualiser's start page shows.

```sh
tools/viz/elfinfo.py -o target/viz/elfinfo.json      # default kernel: target/i486-os/debug/kernel
```

Exit status 0 on success, 2 if the kernel or a tool is missing.

## JSON

| Key | Content | From |
|-----|---------|------|
| `kernel` | Path, git commit, entry point, build profile | `readelf -h`, `git` |
| `kernel_range` | `__kernel_start`, `__kernel_end`: everything in between is kernel code or data | `nm` |
| `sections` | Allocated sections: name, VMA (linked address), LMA (load address), size, flags. Equal until step 9 moves the kernel to the higher half | `readelf -SW`, `readelf -lW` |
| `symbols` | Functions and data with address, size and kind (`function`, `rodata`, `data`, `bss`). An assembly label without a size (`_start`) gets the distance to the next symbol | `nm -n -S --demangle` |
| `functions` | Per function, its instructions: address, length in bytes, text, kind (`call`, `ret`, `jmp`, `branch`, `hlt`, `iret`, `other`), and for calls and jumps the target address, function and offset. The `int3` padding between functions is dropped | `objdump -d -C` (lengths from the raw bytes) |
| `call_graph` | For each function reachable from `_start`: the functions it calls, plus tail jumps (a `jmp` to another function's first instruction) | derived |
| `multiboot` | The Multiboot 1 header: file offset, address, magic, flags (decoded), checksum, valid | file bytes |
| `regions` | Fixed PC memory regions (IVT, BDA, VGA memory, option ROMs, SeaBIOS, reset vector) | built in |
| `boot_phases` | The boot as phases with typical instruction counts (see [README.md](README.md)) | built in |

For the current debug kernel: 5 sections, 504 functions, about 20 000 instructions, 147 functions
reachable from `_start`, 1.8 MB of JSON.

## How the trace and replay use it

| Field | Used for |
|-------|----------|
| `kernel_range` | Classify a PC as kernel or firmware; the range for QEMU's `-dfilter` |
| Instruction `kind` and `length` | Rebuild the call stack from a trace: after a `call`, the return address is `address + length` |
| `call_graph` | The start page's graph; checking a trace against the static calls |

## Tests

[`tools/viz/test_elfinfo.py`](../../tools/viz/test_elfinfo.py): parsers on trimmed real tool
output (sections with and without a higher-half split, symbol sizes, instruction kinds and targets,
padding, tail jumps, Multiboot decoding), plus checks against the built debug kernel if there is one
(entry = `_start`, `_start` → `kmain` → `serial::init`/`vga::init`/`_print`, header at
`__kernel_start`, every instruction has a length).

```sh
tools/viz/test_elfinfo.py
```
