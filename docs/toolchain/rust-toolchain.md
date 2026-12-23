# `rust-toolchain.toml`: the pinned Rust version

[`rust-toolchain.toml`](../../rust-toolchain.toml) tells `rustup` which Rust to use inside this
repo. Whenever `cargo` or `rustc` runs here, `rustup` picks that toolchain, and installs it first if
it is missing.

```toml
[toolchain]
channel = "nightly-2026-12-20"
components = ["rust-src", "llvm-tools"]
profile = "minimal"
```

| Key | Value | Meaning |
|-----|-------|---------|
| `channel` | `nightly-2026-12-20` | A dated nightly. Nightly is needed for `build-std` and the JSON target (see [cargo-config.md](cargo-config.md)); the date pins it so an upstream change can't break the build unannounced |
| `components` | `rust-src` | The source code of `core`, `alloc` and `compiler_builtins`. `build-std` compiles these for our target, because no prebuilt copy exists |
| | `llvm-tools` | LLVM's binary tools (`llvm-objdump`, `llvm-readobj`, `llvm-nm`, ...) matching this compiler |
| `profile` | `minimal` | Only `rustc`, `cargo` and `rust-std` for the host; no docs, `clippy` or `rustfmt` unless added to `components` |

## Updating the nightly

| Step | Command |
|------|---------|
| 1. Change `channel` to a newer date | edit the file |
| 2. Rebuild from scratch | `cargo clean && cargo build` |
| 3. Run the kernel tests (from step 4 on) | `cargo test` |
| 4. Commit the new date on its own | so a breakage is easy to bisect |

If the build fails after an update, the usual cause is a changed field in the target spec format;
compare with `rustc -Z unstable-options --print target-spec-json --target i686-unknown-none`.

## Where things land

| What | Path |
|------|------|
| The toolchain | `~/.rustup/toolchains/nightly-2026-12-20-x86_64-unknown-linux-gnu/` |
| `rust-src` | `.../lib/rustlib/src/rust/library/` |
| LLVM tools | `.../lib/rustlib/x86_64-unknown-linux-gnu/bin/` |
