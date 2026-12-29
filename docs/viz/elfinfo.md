# `tools/viz/elfinfo.py`: static facts from the kernel ELF

[`tools/viz/elfinfo.py`](../../tools/viz/elfinfo.py) reads the built kernel with `readelf`, `nm`
and `objdump` (no emulator) and writes the JSON the visualiser's start page shows.

```sh
tools/viz/elfinfo.py -o target/viz/elfinfo.json      # default kernel: target/i486-os/debug/kernel
```

Exit status 0 on success, 2 if the kernel or a tool is missing, or the ELF has no
`__boot_start`/`__boot_end`/`__kernel_start`/`__kernel_end` (not linked with `kernel/linker.ld`).

## JSON

| Key | Content | From |
|-----|---------|------|
| `kernel` | Path (relative to the repository, else only the file name: the JSON goes into an HTML page), the repository HEAD with `-dirty` if the work tree has changes (the ELF does not record the commit it was built from), entry point, build profile, crate name (the prefix of our own symbols, from the file name), SHA-256 of the kernel file (`build_page.py` checks a recording against it) | `readelf -h`, `git` |
| `kernel_ranges` | Two ranges since step 9: `__boot_start`..`__boot_end` (the low `.multiboot` and `.boot`, physical: the boot stub runs before paging) and `__kernel_start`..`__kernel_end` (the high sections, virtual). A PC in either is kernel | `nm` |
| `kernel_image` | The whole image as loaded, physical: `__boot_start` to the load address of `__kernel_end` (for the physical map) | `nm`, `readelf -lW` |
| `sections` | Allocated sections: name, VMA (linked address), LMA (load address), size, flags, file offset. Equal for `.multiboot` and `.boot`; VMA = LMA + 0xC0000000 for the rest (step 9). Code sections (flag X) also carry `bytes`: their contents as one hex string, which the instruction details box slices by address − VMA and length (about 130 KB for `.text`) | `readelf -SW`, `readelf -lW`, the file |
| `symbols` | Functions and data with address, size and kind (`function`, `rodata`, `data`, `bss`). An assembly label without a size (`_start`) gets the distance to the next symbol | `nm -n -S --demangle` |
| `functions` | Per function, its instructions: address, length in bytes, text, kind (`call`, `ret`, `jmp`, `branch`, `hlt`, `iret`, `other`), and for calls and jumps the target address, function and offset. A call through a register or memory has no target and is marked `indirect`. The `int3` padding between functions is dropped | `objdump -d -C --insn-width=16`: one run; the raw bytes give the length (the default width of 7 bytes would split longer instructions over two lines) |
| `call_graph` | For each function reachable from the entry: the functions it calls, plus tail jumps (a `jmp` to another function's first instruction), plus the boot stub's `jmp ecx` from `_start` to `_start_high`, which the disassembly cannot follow. Keyed by function address (a string in JSON): `objdump -C` drops the hash, so two instances of a generic function print the same name. Indirect calls make no edge | derived |
| `multiboot` | The Multiboot 1 header: file offset, address, magic, flags (decoded), checksum, valid | file bytes |
| `regions` | Fixed PC memory regions (IVT, BDA, VGA memory, option ROMs, SeaBIOS, reset vector) | built in |
| `boot_phases` | The boot as phases with typical instruction counts (see [README.md](README.md)) | built in |

For the current debug kernel: 5 sections, 504 functions (26 names appear more than once), about
20 000 instructions (up to 11 bytes long), 26 indirect calls, 159 functions reachable from `_start`,
1.8 MB of JSON.

## How the trace and replay use it

| Field | Used for |
|-------|----------|
| `kernel_ranges` | Classify a PC as kernel or firmware; QEMU's `-dfilter` gets both ranges, comma separated. The sections bar on the start page shows the high range |
| `kernel_image` | The "Kernel image" row of the physical map |
| Instruction `kind` and `length` | Rebuild the call stack from a trace: after a `call`, the return address is `address + length` |
| `call_graph` | The start page's graph; checking a trace against the static calls |

## Tests

[`tools/viz/test_elfinfo.py`](../../tools/viz/test_elfinfo.py): parsers on trimmed real tool
output (sections with and without a higher-half split, including a section that is not first in its
segment; symbol sizes; instruction kinds, targets and lengths up to 10 bytes; indirect calls;
padding; tail jumps; two functions with the same name; paths; Multiboot decoding), plus checks
against the built debug kernel if there is one (entry = `_start`, `_start` → `_start_high` →
`kmain` → `serial::init`/`vga::init`/`_print`, header at `__boot_start`, instruction lengths add up within
each function, no home directory in the path).

```sh
tools/viz/test_elfinfo.py
```
