# `kernel/Cargo.toml`: the kernel crate

[`kernel/Cargo.toml`](../../kernel/Cargo.toml) declares the `kernel` package, a member of the
workspace (see [workspace.md](../toolchain/workspace.md)).

| Key | Value | Meaning |
|-----|-------|---------|
| `name` | `kernel` | Package name. Also the name of the output file: `target/i486-os/debug/kernel` |
| `edition` | `2024` | Rust 2024 edition. One visible effect: attributes that can break memory safety must be written `#[unsafe(...)]` |
| `[[bin]]` | `path = "src/main.rs"` | The crate builds one executable, the kernel ELF |
| `test` | `true` | `cargo test` builds the kernel with `cfg(test)` and boots it in QEMU, where the kernel's own harness runs the tests (see [testing.md](testing.md)). The test build's file name is `kernel-HASH`, which tells `run.py` it is a test |
| `bench` | `false` | Same, for `cargo bench` |

No `build = "build.rs"` line is needed: cargo runs a `build.rs` next to `Cargo.toml` automatically
(see [linker-script.md](linker-script.md)).

There are no `[dependencies]` yet. Only small utility crates such as `spin` and `bitflags` are
planned (see the decisions in [steps.md](../steps.md)).
