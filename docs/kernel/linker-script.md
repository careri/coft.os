# The linker script: `linker.ld`

The linker joins the compiled code into one ELF file and decides the address of every function
and variable. [`kernel/linker.ld`](../../kernel/linker.ld) overrides LLD's defaults (made for
programs that an OS loads) with a layout for a kernel that Multiboot loads at a fixed address.

## Layout

| Part | Contents | Address |
|------|----------|---------|
Two parts since step 9: a few bytes that run before paging, linked where they load, and the rest
linked in the higher half (VMA = LMA + 0xC0000000, written `AT(ADDR(x) - KERNEL_BASE)`).

| Part | Contents | VMA (link address) | LMA (load address) |
|------|----------|--------------------|--------------------|
| `ENTRY(_start)` | The entry point recorded in the ELF header: physical, so the loader needs no translation | in `.boot` | |
| `. = 1M`, `__boot_start` | Below 1 MiB are the BIOS data, VGA memory and ROMs (see [memory-map.md](memory-map.md)) | 0x00100000 | 0x00100000 |
| `.multiboot` | The 12-byte Multiboot 1 header (see [boot.md](boot.md)). `KEEP` stops the linker from discarding it. Its own section, not code, so disassemblers leave it alone | 0x00100000 | 0x00100000 |
| `.boot` | `_start`: turns paging on ([paging.md](paging.md)) | 0x0010000C | the same |
| `__boot_end` | End of the low part | ~0x00100055 | |
| `. = ALIGN(4K) + KERNEL_BASE`, `__kernel_start` | The high part starts | 0xC0101000 | 0x00101000 |
| `.text` | Machine code, from `__text_start`; `_start_high` | 0xC0101000 | 0x00101000 |
| `.rodata` | Constants and string literals, padded to `__rodata_end` | next 4 KiB | VMA − 0xC0000000 |
| `.data` | Initialised statics | next 4 KiB | VMA − 0xC0000000 |
| `.bss` | `__guard_page` (4 KiB, never mapped), the boot stack right above it, then the other zeroed statics. Takes no space in the file | next 4 KiB | VMA − 0xC0000000 |
| `__kernel_end` | End of the kernel (virtual) | after `.bss` | |
| `.comment`, `.debug_*`, `.symtab`, `.strtab`, `.shstrtab` | Compiler version, debug info for gdb, symbol and name tables. Not loaded into memory | 0 (file only) |
| `/DISCARD/` | `.eh_frame` (unwind tables): useless with `panic = abort` | dropped |

| Detail | Why |
|--------|-----|
| `ALIGN(4K)` on each section | Pages are 4 KiB, and each section gets its own permissions: `.text` and `.rodata` read-only (`__text_start`..`__rodata_end`), `.data` and `.bss` writable. The 486 has no no-execute bit |
| `ASSERT`s | `__text_start`, `__rodata_end` and `__guard_page` page aligned; the image ends below 4 MiB physical (the boot page table maps 0–4 MiB) |
| `*(.text .text.*)` | rustc puts every function in its own section (`.text.<name>`) so unused ones can be dropped; this gathers them back into one |
| `__boot_start` .. `__kernel_end` | The frame allocator must never hand out the kernel's own memory: `frames::kernel_range()` takes `__boot_start` (physical) to `__kernel_end` − 0xC0000000. The visualiser classifies PCs with both parts: `__boot_start`..`__boot_end` and `__kernel_start`..`__kernel_end` |
| `*(COMMON)` in `.bss` | Uninitialised globals some object files emit; they belong with the zeroed data |

### `.data` and `.bss`

Both hold static variables; they differ in what the file must carry.

| | `.data` | `.bss` |
|---|---|---|
| Holds | Statics with a non-zero start value | Statics that start at zero (the 16 KiB boot stack, a lock that starts unlocked) |
| In the ELF file | The bytes themselves (section type `PROGBITS`) | Only a size, no bytes (`NOBITS`) |
| At load | Copied from the file | The loader clears that much memory to zero |
| Debug kernel now | 0x120 bytes at 0xC0130000 | about 0x4D000 bytes at 0xC0131000: the guard page, the boot stack, the boot page tables, the frame bitmaps |

`readelf -lW` shows it as one writable segment whose size in the file (`0x18`, only `.data`) is
smaller than its size in memory (up to the end of `.bss`); the loader zeroes the
difference. So a large zeroed array costs nothing in the file. The name `.bss` is historical: "Block
Started by Symbol", an assembler directive from the 1950s.

`.multiboot` comes first so the header lands in the first 8 KiB of the file (offset 0x1000), where
the loader searches. The loader loads every segment at its LMA (physical) and jumps to `_start`;
only after the boot stub has turned paging on do the VMAs of the high sections work.

## How the script reaches the linker

[`kernel/build.rs`](../../kernel/build.rs) runs before the kernel is compiled and prints three
instructions to cargo:

| Line | Effect |
|------|--------|
| `cargo:rustc-link-arg-bins=-T<path>/linker.ld` | Pass `-T linker.ld` to LLD when linking the kernel binary |
| `cargo:rustc-link-arg-bins=--orphan-handling=error` | Fail the link if any input section is not named in the script. Without it LLD places such *orphan* sections wherever it likes, possibly outside `__kernel_start`..`__kernel_end`. That is why the script also lists the debug and symbol-table sections |
| `cargo:rerun-if-changed=<path>/linker.ld` | Relink when the script changes (cargo would not notice otherwise) |

The path comes from `CARGO_MANIFEST_DIR`, so it works no matter where cargo is run from.

## Checking it

```sh
readelf -lW target/i486-os/debug/kernel   # LOAD segment at PhysAddr 0x00100000
nm target/i486-os/debug/kernel            # __kernel_start, _start, __kernel_end
tools/check_elf.py                        # all of it, automatically
```
