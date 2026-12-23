# `kernel/Cargo.toml`: the kernel crate

[`kernel/Cargo.toml`](../../kernel/Cargo.toml) declares the `kernel` package, a member of the
workspace (see [workspace.md](../toolchain/workspace.md)).

```toml
[package]
name = "kernel"
version = "0.1.0"
edition = "2024"

[[bin]]
name = "kernel"
path = "src/main.rs"
test = false
bench = false
```

| Key | Value | Meaning |
|-----|-------|---------|
| `name` | `kernel` | Package name. Also the name of the output file: `target/i486-os/debug/kernel` |
| `edition` | `2024` | Rust 2024 edition. One visible effect: attributes that can break memory safety must be written `#[unsafe(...)]`, as in `#[unsafe(no_mangle)]` |
| `[[bin]]` | | The crate builds one executable, the kernel ELF, from `src/main.rs` |
| `test` | `false` | `cargo test` skips it. The normal test harness needs `std` and would fail to build; the kernel's own test harness that runs in QEMU arrives at step 4 |
| `bench` | `false` | Same, for `cargo bench` |

No `build = "build.rs"` line is needed: cargo runs a `build.rs` next to `Cargo.toml` automatically
(see [linker-script.md](linker-script.md)).

There are no `[dependencies]` yet. `spin` and `bitflags` are the only ones the roadmap allows.
