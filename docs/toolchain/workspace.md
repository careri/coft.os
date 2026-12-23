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

[profile.release]
panic = "abort"
```

| Key | Meaning |
|-----|---------|
| `resolver = "3"` | The current cargo dependency resolver (the default for edition 2024) |
| `members` | Crates in the workspace. They share one `target/` and one `Cargo.lock` |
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
| [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | Package `kernel`, edition 2024, built as a library from `src/lib.rs` |
| [`kernel/src/lib.rs`](../../kernel/src/lib.rs) | Only `#![no_std]`. It exists to prove that `core` builds for the target |

`#![no_std]` means the crate links only `core` (and later `alloc`), not `std`: there is no OS to
provide files, threads or a heap.

At step 1 the kernel becomes a binary: `#![no_main]`, a `_start` entry point, a panic handler and a
linker script.
