# A freestanding binary

[`kernel/src/main.rs`](../../kernel/src/main.rs) is a Rust program that runs with nothing
underneath it: no OS, no C library, no runtime. Normal Rust programs rely on all three, so a few
things must be switched off and replaced by our own code.

## What a normal program has, and what replaces it

| Normally | Provided by | In the kernel |
|----------|-------------|---------------|
| `std` (files, threads, heap, printing) | The OS | `#![no_std]`: only `core`. `alloc` comes back at step 10 |
| `main()` | `std` and the C runtime (`crt0`), which set up the stack and arguments, then call `main` | `#![no_main]`; the asm `_start` in [`boot.rs`](boot.md) calls `kmain` |
| Panic handling (print a message, unwind the stack) | `std` | `#[panic_handler]`, which prints the message on screen and COM1, then halts (see [console.md](console.md)) |
| A stack | The OS, before the program starts | `_start` points `ESP` at a 16 KiB array in `.bss` (see [boot.md](boot.md)) |
| `memcpy`, `memset`, ... | The C library | `compiler_builtins` with `compiler-builtins-mem` (see [cargo-config.md](../toolchain/cargo-config.md)) |

## The code

| Item | Why it looks like this |
|------|------------------------|
| `#![no_std]` | Link `core` only. `std` needs an OS |
| `#![no_main]` | Don't generate the usual `main` wrapper; there is nobody to call it |
| `_start` in assembly ([`boot.rs`](boot.md)) | The entry point named by `ENTRY(_start)` in the linker script. It must be assembly because Rust code needs a stack, and nothing has set one up yet. `.global _start` keeps the name unmangled |
| `kmain` with `extern "C"` | Use the C calling convention, so the arguments `_start` pushes on the stack (`magic`, `multiboot_info`) arrive in the right parameters. `_start` refers to it with `sym`, so it needs no `#[unsafe(no_mangle)]` |
| `-> !` | `kmain` never returns. There is nothing to return to |
| `#[panic_handler]` | `core` requires exactly one function that handles `panic!`. It receives the message and location in `PanicInfo`. It runs `cli` first, so interrupt handlers (from step 7) stop running after a panic, then prints the message without waiting for locks |
| `halt_forever()` with `hlt` in a loop | `hlt` stops the CPU until an interrupt arrives. The loop puts it back to sleep after one. A bare `loop {}` would spin at 100% CPU. Since step 7 only the panic handler ends there (with interrupts off); a booted kernel runs `idle()` ([interrupts.md](interrupts.md#turning-interrupts-on-the-idle-loop)) |

## Getting to `_start`

At step 1 the binary linked but QEMU refused it ("Error loading uncompressed kernel without PVH ELF
Note"): there was no Multiboot header, and `_start` would have run without a stack. Step 2 moved
`_start` into assembly in [`boot.rs`](boot.md), which sets up a stack and calls `kmain`, the first
Rust function.

```mermaid
flowchart LR
    s1["Step 1<br/>_start exists, linked at 1 MiB"] --> s2["Step 2<br/>+ Multiboot header<br/>+ asm _start: stack, call kmain"] --> s3["Step 3<br/>+ output, panic message"]
```
