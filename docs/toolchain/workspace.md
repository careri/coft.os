# The workspace

The repo is a cargo workspace with two members: the kernel and, from step 12, the user programs
([`user/`](../user/README.md)).

## `Cargo.toml` (workspace root)

[`Cargo.toml`](../../Cargo.toml):

| Key | Meaning |
|-----|---------|
| `resolver = "3"` | The current cargo dependency resolver (the default for edition 2024) |
| `members` | `kernel`, `user`. They share one `Cargo.lock`; `run.py` builds `user` in its own `target/user` |
| `default-members = ["kernel"]` | `cargo build`, `cargo run`, `cargo test` mean the kernel |
| `[profile.dev] debug = "full"` | Full debug info in dev builds, so gdb can show variables and arguments, not only line numbers. Without it this toolchain built with line tables only ("partial debuginfo"), and [`test_boot.py`](test-boot.md) could not read `kmain`'s arguments |
| `panic = "abort"` (dev and release) | No unwinding: a panic goes straight to the panic handler. The target spec already says this; stating it in the profiles keeps cargo from expecting unwinding support |

## `Cargo.lock`

Records the exact versions of the workspace's dependencies. Today it lists only `kernel` and `user`; crates
such as `spin` and `bitflags` will appear here when they are added. It is committed so every
checkout builds the same thing.

The crates that `build-std` pulls in for `core` and `alloc` are not in it. They are pinned by the
standard library's own lock file inside `rust-src`, so the pinned nightly pins them too.

## The kernel crate

See [docs/kernel/](../kernel/README.md) for `kernel/Cargo.toml`, `build.rs`, `linker.ld` and the
sources.
