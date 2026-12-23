# Kernel

The kernel binary itself, step by step (see [steps.md](../steps.md)).

## Files

| File | Purpose | Doc |
|------|---------|-----|
| [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | Declares the `kernel` crate: one binary, no cargo tests yet | [cargo-toml.md](cargo-toml.md) |
| [`kernel/build.rs`](../../kernel/build.rs) | Hands the linker script to the linker, rejects unplaced sections | [linker-script.md](linker-script.md#how-the-script-reaches-the-linker) |
| [`kernel/linker.ld`](../../kernel/linker.ld) | Memory layout: sections at 1 MiB, 4 KiB aligned | [linker-script.md](linker-script.md) |
| [`kernel/src/main.rs`](../../kernel/src/main.rs) | `no_std`/`no_main`, `kmain`, panic handler | [freestanding.md](freestanding.md) |
| [`kernel/src/boot.rs`](../../kernel/src/boot.rs) | Multiboot 1 header, boot stack, asm `_start` that calls `kmain` | [boot.md](boot.md) |

## Topics

| Doc | Covers | Step |
|-----|--------|------|
| [freestanding.md](freestanding.md) | A Rust binary with no OS and no C runtime: what replaces `std`, `main` and the C runtime | 1 |
| [linker-script.md](linker-script.md) | Where each part of the kernel goes in memory, and how `build.rs` passes the script to the linker | 1 |
| [memory-map.md](memory-map.md) | The PC's physical memory below and around the kernel | 1 |
| [cargo-toml.md](cargo-toml.md) | The kernel crate's manifest | 1 |
| [boot.md](boot.md) | How the bootloader finds and starts the kernel, and the machine state `kmain` inherits | 2 |
