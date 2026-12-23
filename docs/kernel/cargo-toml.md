# `kernel/Cargo.toml`: the kernel crate

[`kernel/Cargo.toml`](../../kernel/Cargo.toml) declares the `kernel` package, a member of the
workspace (see [workspace.md](../toolchain/workspace.md)).

| Key | Value | Meaning |
|-----|-------|---------|
| `name` | `kernel` | Package name. Also the name of the output file: `target/i486-os/debug/kernel` |
| `edition` | `2024` | Rust 2024 edition. One visible effect: attributes that can break memory safety must be written `#[unsafe(...)]` |
| `[[bin]]` | `path = "src/main.rs"` | The crate builds one executable, the kernel ELF |
| `test` | `false` | `cargo test` skips it. The normal test harness needs `std` and would fail to build; the kernel's own test harness that runs in QEMU arrives at step 4 |
| `bench` | `false` | Same, for `cargo bench` |

No `build = "build.rs"` line is needed: cargo runs a `build.rs` next to `Cargo.toml` automatically
(see [linker-script.md](linker-script.md)).

There are no `[dependencies]` yet. Only small utility crates such as `spin` and `bitflags` are
planned (see the decisions in [steps.md](../steps.md)).
