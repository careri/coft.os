# `.cargo/config.toml`: how cargo builds for the 486

[`.cargo/config.toml`](../../.cargo/config.toml) holds cargo settings for this repo, so plain
`cargo build` and `cargo run` do the right thing without extra flags.

## `[build]`

| Key | Value | Meaning |
|-----|-------|---------|
| `target` | `i486-os.json` | Compile for our custom target (see [target-spec.md](target-spec.md)) instead of the host. Output goes to `target/i486-os/` |

## `[unstable]` (nightly only)

| Key | Value | Meaning |
|-----|-------|---------|
| `build-std` | `core` | The language core: `Option`, `Result`, iterators, `fmt`, slices. No heap, no OS |
| | `compiler_builtins` | Functions LLVM calls instead of emitting instructions, e.g. 64-bit division (`__udivdi3`) and, with soft float, all float math (`__addsf3`, `__muldf3`, ...) |
| | `alloc` | `Box`, `Vec`, `String`. Builds now, usable once the kernel has a heap (step 10) |
| `build-std-features` | `compiler-builtins-mem` | Adds `memcpy`, `memmove`, `memset` and `memcmp`. Normally the C library provides them; we have none, and the compiler emits calls to them for copies and zeroing |
| `json-target-spec` | `true` | Allows a `.json` file as the target. Without it nightly stops with "`.json` target specs require -Zjson-target-spec" |
| `panic-abort-tests` | `true` | Test builds use `panic = abort` too. Otherwise cargo builds a second `core` for `cargo test` and the build fails with "duplicate lang item in crate `core`" |

Why this needs nightly: `rustup` only ships prebuilt `core` for built-in targets. A custom target
needs `core` compiled from source, and `build-std` is still unstable.

## `[target.'cfg(target_os = "none")']`

| Key | Value | Meaning |
|-----|-------|---------|
| `runner` | `./run.py` | `cargo run` and `cargo test` call `run.py <path to kernel ELF> [args after --]` instead of executing the ELF on the host. The path is relative to the repo root (the folder holding `.cargo/`), so it works from any subfolder |

| Command | Effect |
|---------|--------|
| `cargo run` | Build, check the ELF, then boot in a QEMU window |
| `cargo run -- --headless --gdb` | Build, check, then boot paused and wait for gdb (see [run-py.md](run-py.md)) |
| `cargo test` | Build the test kernel, check it, boot it headless; pass or fail from QEMU's exit code (see [testing.md](../kernel/testing.md)) |

`cfg(target_os = "none")` matches our target (`"os": "none"`), so the runner never applies to host
builds.
