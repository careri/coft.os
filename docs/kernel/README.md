# Kernel

The kernel binary itself, step by step.

| Doc | Covers | Roadmap step |
|-----|--------|--------------|
| [freestanding.md](freestanding.md) | A Rust binary with no OS and no C runtime: `no_std`, `no_main`, `_start`, the panic handler | 1 |
| [linker-script.md](linker-script.md) | `linker.ld`: where each part of the kernel goes in memory, and how `build.rs` passes it to the linker | 1 |
