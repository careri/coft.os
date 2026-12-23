# `.cargo/config.toml`: how cargo builds for the 486

[`.cargo/config.toml`](../../.cargo/config.toml) holds cargo settings for this repo, so plain
`cargo build` does the right thing without extra flags.

```toml
[build]
target = "i486-os.json"

[unstable]
build-std = ["core", "compiler_builtins", "alloc"]
build-std-features = ["compiler-builtins-mem"]
json-target-spec = true
```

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

Why this needs nightly: `rustup` only ships prebuilt `core` for built-in targets. A custom target
needs `core` compiled from source, and `build-std` is still unstable.

## `[target.'cfg(target_os = "none")']`

| Key | Value | Meaning |
|-----|-------|---------|
| `runner` | `./run.py` | `cargo run` calls `run.py <path to kernel ELF> [args after --]` instead of executing the ELF on the host. The path is relative to the repo root (the folder holding `.cargo/`), so it works from any subfolder |

| Command | Effect |
|---------|--------|
| `cargo run` | Build, then boot in a QEMU window |
| `cargo run -- --headless --gdb` | Build, then boot paused and wait for gdb (see [run-py.md](run-py.md)) |

`cfg(target_os = "none")` matches our target (`"os": "none"`), so the runner never applies to host
builds. From step 4, `cargo test` uses the same runner.
