# Boot: Multiboot 1 and the `_start` stub

[`kernel/src/boot.rs`](../../kernel/src/boot.rs) holds the two things a bootloader needs to start
the kernel: a **Multiboot header** that tells the loader "this is a kernel, load me", and **`_start`**,
a few lines of assembly that run first and hand over to Rust.

## From power-on to `kmain`

The diagram is a short overview; each step is explained in more depth further down: the header
search in [The Multiboot 1 header](#the-multiboot-1-header), what the loader leaves behind in
[Machine state when `_start` runs](#machine-state-when-_start-runs), the stub's lines in
[`_start`, line by line](#_start-line-by-line), and `kmain` in [The Rust side](#the-rust-side).

```mermaid
sequenceDiagram
    participant BIOS as BIOS (SeaBIOS)
    participant L as QEMU -kernel<br/>(Multiboot 1 loader)
    participant S as _start (asm)
    participant K as kmain (Rust)
    BIOS->>L: machine reset, BIOS initialised
    L->>L: search the first 8 KiB of the kernel ELF file for 0x1BADB002
    L->>L: load the ELF segments at their physical addresses (1 MiB), zero .bss
    L->>L: build the Multiboot info (memory map) in low memory
    L->>S: jump to the ELF entry point<br/>32-bit protected mode, paging off, interrupts off<br/>EAX = 0x2BADB002, EBX = info address
    S->>S: ESP = boot_stack_top, clear EFLAGS, align, push EBX, push EAX
    S->>K: call kmain(magic, multiboot_info)
    K->>K: check magic, then halt (for now)
```

## The Multiboot 1 header

Twelve bytes in the `.multiboot` section, which [`linker.ld`](linker-script.md) places first
(file offset 0x1000, well inside the first 8 KiB).

The loader searches the **kernel ELF file** given to QEMU's `-kernel` (with `cargo run`,
`target/i486-os/debug/kernel`, passed on by [`run.py`](../toolchain/run-py.md)). It reads the raw
bytes of that file on the host, before anything is in guest memory, so "the first 8 KiB" means file
offsets 0–8191, ELF headers included. `0x1BADB002` is a magic number, not an address.

| Who searches | What |
|--------------|------|
| QEMU's Multiboot loader | The file's first 8 KiB, on 4-byte boundaries, at boot |
| [`tools/check_elf.py`](../toolchain/check-elf.md) | The same file, before every boot, so a missing header fails early |

| Field | Value | Meaning |
|-------|-------|---------|
| `magic` | `0x1BADB002` | "This is a Multiboot 1 kernel" |
| `flags` | `0x00000003` | Bit 0: load modules (the step 13 ramdisk) on 4 KiB boundaries. Bit 1: give us the memory map |
| `checksum` | `-(magic + flags)` | The three fields add up to 0, so a random match is unlikely |

Because the kernel is an ELF file, the loader reads load addresses and the entry point from the
ELF headers; the optional address fields (flag bit 16) are not needed.

## Machine state when `_start` runs

| What | State | Consequence |
|------|-------|-------------|
| CPU mode | 32-bit protected mode, ring 0 | Rust code can run once there is a stack |
| Paging | Off: addresses are physical | The kernel runs at 1 MiB, where it was linked |
| Interrupts | Off (`IF` = 0) | Nothing interrupts us until we turn them on at step 7 |
| `EAX` | `0x2BADB002` | Proves a Multiboot loader started us |
| `EBX` | Physical address of the Multiboot info | Memory map and modules, parsed at step 8 |
| Segments | Flat 4 GiB, but in the loader's GDT | `kmain` loads our own GDT first thing (step 5, [gdt.md](gdt.md)) |
| `ESP` | Undefined | `_start` must set it before any `push` or `call` |
| `EFLAGS` | Only `IF` = 0 and `VM` = 0 are defined | `_start` clears all flags |

## `_start`, line by line

| Instruction | Why |
|-------------|-----|
| `mov esp, offset boot_stack_top` | Point the stack at the top of a 16 KiB array in `.bss`. Stacks grow down |
| `push 0` / `popfd` | Clear all of EFLAGS. Multiboot only defines `IF` and `VM`; the rest is whatever the loader left. This also clears the direction flag, which Rust (and the C ABI) assume is clear, so `memcpy` copies upwards |
| `sub esp, 8` | The i386 System V ABI wants `ESP` 16-byte aligned at a `call`. Two 4-byte pushes follow, so pad by 8 |
| `push ebx` / `push eax` | Arguments go on the stack right to left: `kmain(magic = EAX, multiboot_info = EBX)` |
| `call kmain` | Into Rust |
| `cli; hlt; jmp` | `kmain` never returns (`-> !`). If it somehow did, stop the CPU for good |

## The Rust side

| Item | Detail |
|------|--------|
| `global_asm!` | The assembly lives in a Rust file. Rust's inline assembly uses Intel syntax |
| `const` operands | `{magic}`, `{flags}`, `{checksum}`, `{stack_size}` are filled in from Rust constants, so the numbers live in one place |
| `.type _start, @function` | Marks `_start` as a function in the symbol table, so gdb and `objdump` treat it as code |
| `sym crate::kmain` | Inserts the (mangled) symbol name of `kmain`, so it needs no `#[no_mangle]` |
| `.section .bss.boot_stack, "aw", @nobits` | The stack takes no space in the file; the loader zeroes it |
| `kmain(magic, multiboot_info)` | `extern "C"`, so the stack arguments pushed by `_start` line up. Halts if `magic` is wrong |

## Checking it

| Check | Command |
|-------|---------|
| Header and entry point in the ELF | `readelf -SW target/i486-os/debug/kernel` shows `.multiboot` at 0x100000; [`tools/check_elf.py`](../toolchain/check-elf.md) |
| It boots and `kmain` gets the right arguments | [`tools/test_boot.py`](../toolchain/test-boot.md) |
| By hand | `cargo run -- --gdb`, then `gdb target/i486-os/debug/kernel -ex 'target remote :1234' -ex 'break kernel::kmain' -ex c` |
