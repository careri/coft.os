# The linker script: `linker.ld`

The linker joins the compiled code into one ELF file and decides the address of every function
and variable. [`kernel/linker.ld`](../../kernel/linker.ld) overrides LLD's defaults (made for
programs that an OS loads) with a layout for a kernel that Multiboot loads at a fixed address.

## Layout

| Part | Contents | Address |
|------|----------|---------|
| `ENTRY(_start)` | The entry point recorded in the ELF header | wherever `_start` lands in `.text` |
| `. = 1M` | Start placing sections at 1 MiB. Below that are the BIOS data, VGA memory and ROMs (see [memory-map.md](memory-map.md)) | 0x00100000 |
| `__kernel_start` | Symbol marking the first byte of the kernel | 0x00100000 |
| `.multiboot` | The 12-byte Multiboot 1 header (see [boot.md](boot.md)). `KEEP` stops the linker from discarding it, since no code refers to it | 0x00100000 |
| `.text` | Machine code | 0x00101000 |
| `.rodata` | Constants and string literals | next 4 KiB boundary |
| `.data` | Initialised statics (`static mut X: u32 = 5`) | next 4 KiB boundary |
| `.bss` | Zero-initialised statics. Takes no space in the file; the loader zeroes it | next 4 KiB boundary |
| `__kernel_end` | Symbol marking the end of the kernel | after `.bss` |
| `.comment`, `.debug_*`, `.symtab`, `.strtab`, `.shstrtab` | Compiler version, debug info for gdb, symbol and name tables. Not loaded into memory | 0 (file only) |
| `/DISCARD/` | `.eh_frame` (unwind tables): useless with `panic = abort` | dropped |

| Detail | Why |
|--------|-----|
| `ALIGN(4K)` on each section | Pages are 4 KiB. From step 9 each section gets its own page permissions: `.text` read-only and executable, `.rodata` read-only, `.data` and `.bss` writable |
| `*(.text .text.*)` | rustc puts every function in its own section (`.text.<name>`) so unused ones can be dropped; this gathers them back into one |
| `__kernel_start` / `__kernel_end` | The frame allocator (step 8) must never hand out the kernel's own memory. These tell it where that is |
| `*(COMMON)` in `.bss` | Uninitialised globals some object files emit; they belong with the zeroed data |

### `.data` and `.bss`

Both hold static variables; they differ in what the file must carry.

| | `.data` | `.bss` |
|---|---|---|
| Holds | Statics with a non-zero start value | Statics that start at zero (the 16 KiB boot stack, a lock that starts unlocked) |
| In the ELF file | The bytes themselves (section type `PROGBITS`) | Only a size, no bytes (`NOBITS`) |
| At load | Copied from the file | The loader clears that much memory to zero |
| Debug kernel now | 0x18 bytes at 0x116000 | 0x4000 bytes (the boot stack) at 0x117000 |

`readelf -lW` shows it as one writable segment whose size in the file (`0x18`, only `.data`) is
smaller than its size in memory (`0x5000`, up to the end of `.bss`); the loader zeroes the
difference. So a large zeroed array costs nothing in the file. The name `.bss` is historical: "Block
Started by Symbol", an assembler directive from the 1950s.

`.multiboot` comes first so the header lands in the first 8 KiB of the file (offset 0x1000), where
the loader searches. Step 9 splits the addresses into VMA 0xC0100000 and LMA 0x100000 for the higher half.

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
