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

## Planned additions

| Step | Addition | Purpose |
|------|----------|---------|
| 2 | `[target.'cfg(target_os = "none")'] runner = "./run.py"` | `cargo run` boots the kernel in QEMU |
| 4 | the same runner, used by `cargo test` | kernel tests run inside QEMU |
