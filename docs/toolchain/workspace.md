# The workspace and the kernel crate

The repo is a cargo workspace. For now it has one member, the kernel; user programs (step 13)
will become more members.

## `Cargo.toml` (workspace root)

[`Cargo.toml`](../../Cargo.toml):

```toml
[workspace]
resolver = "3"
members = ["kernel"]

[profile.dev]
panic = "abort"
debug = "full"   # variable names and types for gdb

[profile.release]
panic = "abort"
```

| Key | Meaning |
|-----|---------|
| `resolver = "3"` | The current cargo dependency resolver (the default for edition 2024) |
| `members` | Crates in the workspace. They share one `target/` and one `Cargo.lock` |
| `debug = "full"` | Full debug info in dev builds, so gdb can show variables and arguments, not only line numbers. [`test_boot.py`](test-boot.md) relies on it |
| `panic = "abort"` | No unwinding: a panic goes straight to the panic handler. The target spec already says this; stating it in the profiles keeps cargo from expecting unwinding support |

## `Cargo.lock`

Records the exact versions of the workspace's dependencies. Today it lists only `kernel`; crates
such as `spin` and `bitflags` will appear here when they are added. It is committed so every
checkout builds the same thing.

The crates that `build-std` pulls in for `core` and `alloc` are not in it. They are pinned by the
standard library's own lock file inside `rust-src`, so the pinned nightly pins them too.

## `kernel/`

| File | Content |
|------|---------|
| [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | Package `kernel`, edition 2024, one binary from `src/main.rs`. `test = false` and `bench = false` until the kernel test harness exists (step 4) |
| [`kernel/build.rs`](../../kernel/build.rs) | Passes the linker script to the linker (see [linker-script.md](../kernel/linker-script.md)) |
| [`kernel/linker.ld`](../../kernel/linker.ld) | The kernel's memory layout |
| [`kernel/src/main.rs`](../../kernel/src/main.rs) | `#![no_std]`, `#![no_main]`, `_start` and the panic handler (see [freestanding.md](../kernel/freestanding.md)) |

`#![no_std]` means the crate links only `core` (and later `alloc`), not `std`: there is no OS to
provide files, threads or a heap.
