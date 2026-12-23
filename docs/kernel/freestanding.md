# A freestanding binary

[`kernel/src/main.rs`](../../kernel/src/main.rs) is a Rust program that runs with nothing
underneath it: no OS, no C library, no runtime. Normal Rust programs rely on all three, so a few
things must be switched off and replaced by our own code.

## What a normal program has, and what replaces it

| Normally | Provided by | In the kernel |
|----------|-------------|---------------|
| `std` (files, threads, heap, printing) | The OS | `#![no_std]`: only `core`. `alloc` comes back at step 10 |
| `main()` | `std` and the C runtime (`crt0`), which set up the stack and arguments, then call `main` | `#![no_main]` and our own `_start` |
| Panic handling (print a message, unwind the stack) | `std` | `#[panic_handler]`, which halts for now (prints from step 3) |
| A stack | The OS, before the program starts | Nobody yet. The boot stub sets one up at step 2 |
| `memcpy`, `memset`, ... | The C library | `compiler_builtins` with `compiler-builtins-mem` (see [cargo-config.md](../toolchain/cargo-config.md)) |

## The code

| Item | Why it looks like this |
|------|------------------------|
| `#![no_std]` | Link `core` only. `std` needs an OS |
| `#![no_main]` | Don't generate the usual `main` wrapper; there is nobody to call it |
| `#[unsafe(no_mangle)]` on `_start` | Keep the symbol name exactly `_start`. Rust normally mangles names (e.g. `_RNvCs…6kernel12halt_forever`), and the linker script's `ENTRY(_start)` must find it |
| `extern "C"` | Use the C calling convention, which the assembly boot stub (step 2) knows how to call |
| `-> !` | `_start` never returns. There is nothing to return to |
| `#[panic_handler]` | `core` requires exactly one function that handles `panic!`. It receives the message and location in `PanicInfo` |
| `halt_forever()` with `hlt` in a loop | `hlt` stops the CPU until an interrupt arrives. The loop puts it back to sleep after one. A bare `loop {}` would spin at 100% CPU |

## Step 1 is not bootable yet

The binary links, but QEMU's `-kernel` rejects it ("Error loading uncompressed kernel without PVH ELF
Note"): it has no Multiboot header, and `_start` would run without a stack. Step 2 adds both. Until then, [`tools/check_elf.py`](../toolchain/check-elf.md)
is how to check that the binary is right.

```mermaid
flowchart LR
    s1["Step 1<br/>_start exists, linked at 1 MiB"] --> s2["Step 2<br/>+ Multiboot header<br/>+ asm stub: stack, call kmain"] --> s3["Step 3<br/>+ output, panic message"]
```
