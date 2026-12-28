# Kernel

The kernel binary itself, step by step (see [steps.md](../steps.md)).

## Files

| File | Purpose | Doc |
|------|---------|-----|
| [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | Declares the `kernel` crate: one binary; `cargo test` runs its tests in QEMU | [cargo-toml.md](cargo-toml.md) |
| [`kernel/build.rs`](../../kernel/build.rs) | Hands the linker script to the linker, rejects unplaced sections | [linker-script.md](linker-script.md#how-the-script-reaches-the-linker) |
| [`kernel/linker.ld`](../../kernel/linker.ld) | Memory layout: sections at 1 MiB, 4 KiB aligned | [linker-script.md](linker-script.md) |
| [`kernel/src/main.rs`](../../kernel/src/main.rs) | `no_std`/`no_main`, `kmain`, panic handler, test harness attributes | [freestanding.md](freestanding.md), [console.md](console.md) |
| [`kernel/src/boot.rs`](../../kernel/src/boot.rs) | Multiboot 1 header, boot stack, asm `_start` that calls `kmain` | [boot.md](boot.md) |
| [`kernel/src/gdt.rs`](../../kernel/src/gdt.rs) | Our GDT: flat kernel and user segments, TSS slots; loads every segment register | [gdt.md](gdt.md) |
| [`kernel/src/tss.rs`](../../kernel/src/tss.rs) | The main TSS and the double-fault task (its own stack and entry) | [tss.md](tss.md) |
| [`kernel/src/idt.rs`](../../kernel/src/idt.rs) | The IDT: interrupt gates for exceptions, a task gate for the double fault | [exceptions.md](exceptions.md) |
| [`kernel/src/exceptions.rs`](../../kernel/src/exceptions.rs) | Exception stubs, the frame, the Rust handler, the double-fault task, the test hook | [exceptions.md](exceptions.md) |
| [`kernel/src/port.rs`](../../kernel/src/port.rs) | `inb`/`outb`: I/O port access | [ports.md](ports.md) |
| [`kernel/src/sync.rs`](../../kernel/src/sync.rs) | `SpinLock<T>` for global state; `CpuShared<T>` for tables the CPU writes (GDT, IDT, TSS) | [spin-lock.md](spin-lock.md) |
| [`kernel/src/serial.rs`](../../kernel/src/serial.rs) | COM1 (16550 UART), `serial_println!` | [serial.md](serial.md) |
| [`kernel/src/vga.rs`](../../kernel/src/vga.rs) | VGA text screen: cursor, wrapping, scrolling, colours | [vga.md](vga.md) |
| [`kernel/src/rtc.rs`](../../kernel/src/rtc.rs) | CMOS real-time clock: the date and time | [rtc.md](rtc.md) |
| [`kernel/src/testing.rs`](../../kernel/src/testing.rs) | Test builds only: runs every `#[test_case]`, reports through QEMU's exit code | [testing.md](testing.md) |
| [`kernel/src/console.rs`](../../kernel/src/console.rs) | `print!`/`println!` to both outputs, panic messages | [console.md](console.md) |

## Topics

| Doc | Covers | Step |
|-----|--------|------|
| [freestanding.md](freestanding.md) | A Rust binary with no OS and no C runtime: what replaces `std`, `main` and the C runtime | 1 |
| [linker-script.md](linker-script.md) | Where each part of the kernel goes in memory, and how `build.rs` passes the script to the linker | 1 |
| [memory-map.md](memory-map.md) | The PC's physical memory below and around the kernel | 1 |
| [cargo-toml.md](cargo-toml.md) | The kernel crate's manifest | 1 |
| [boot.md](boot.md) | How the bootloader finds and starts the kernel, and the machine state `kmain` inherits | 2 |
| [ports.md](ports.md) | The x86 I/O address space, `in` and `out` | 3 |
| [spin-lock.md](spin-lock.md) | Guarding globals with a lock built from one atomic instruction | 3 |
| [serial.md](serial.md) | Programming the 16550 UART and sending bytes | 3 |
| [vga.md](vga.md) | The text buffer at 0xB8000, attributes, scrolling | 3 |
| [console.md](console.md) | The print macros and how panics are reported without deadlocking | 3 |
| [rtc.md](rtc.md) | Reading the date and time from the CMOS clock chip | 3 (extra) |
| [gdt.md](gdt.md) | Segment selectors and descriptors, a flat model, loading the GDT and reloading CS | 5 |
| [tss.md](tss.md) | Task State Segments: the layout, the main TSS, the double-fault task, the busy bit | 6 |
| [exceptions.md](exceptions.md) | CPU exceptions: the IDT, gates, stubs, the frame, the double fault, testing them | 6 |
| [testing.md](testing.md) | `cargo test`: kernel tests inside QEMU, pass or fail through the exit code | 4 |
