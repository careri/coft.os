# The target spec: `i486-os.json`

[`i486-os.json`](../../i486-os.json) tells `rustc` and LLVM what machine the kernel is compiled for:
the CPU, how data is laid out in memory, how floating point works, and how the result is linked.
Rust has no built-in target for a bare-metal 486, so we describe one ourselves.

## How it is used

| Where | What happens |
|-------|--------------|
| [`.cargo/config.toml`](../../.cargo/config.toml) `build.target` | Every `cargo build` uses this target |
| `[unstable] build-std` | No prebuilt `core` exists for a custom target, so cargo compiles `core`, `compiler_builtins` and `alloc` from source (`rust-src`) for it |
| `[unstable] json-target-spec` | Nightly refuses `.json` targets without this flag |
| `target/i486-os/` | Build output lands here, named after the JSON file |

The file started as a copy of the built-in `i686-unknown-none` target, adjusted for a 486 and a
kernel loaded at a fixed address. To see a built-in spec for comparison:

```sh
rustc -Z unstable-options --print target-spec-json --target i686-unknown-none
```

## Fields

### The CPU

| Field | Value | Meaning |
|-------|-------|---------|
| `arch` | `x86` | 32-bit x86 (as opposed to `x86_64`). Sets `cfg(target_arch = "x86")` |
| `cpu` | `i486` | LLVM only emits instructions a 486 has. No `cmov`, `cmpxchg8b`, `rdtsc` or `cpuid`-dependent code (all Pentium and later). QEMU's `-cpu 486` traps only some newer instructions (`cmov`, `cmpxchg8b`, SSE) and runs others (`rdtsc`, `cpuid`, MMX, long `nop`), so [`check_elf.py`](check-elf.md) checks the binary before every boot |
| `llvm-target` | `i486-unknown-none-elf` | The LLVM target triple: architecture, vendor (none), OS (none), object format (ELF) |
| `target-pointer-width` | `32` | `usize` and pointers are 32 bits. Must match `data-layout` |
| `max-atomic-width` | `32` | The widest atomic type is `AtomicU32`. 64-bit atomics would need `cmpxchg8b`, which the 486 lacks |

### Floating point and SIMD

| Field | Value | Meaning |
|-------|-------|---------|
| `features` | `-mmx,-sse,-sse2,+soft-float` | Never use MMX/SSE registers (the 486 has none) and never use the x87 FPU: `f32`/`f64` math becomes calls into `compiler_builtins`. A kernel avoids FPU and SIMD registers because interrupt handlers would otherwise have to save and restore them |
| `rustc-abi` | `softfloat` | Tells `rustc` that floats are passed in integer registers or on the stack, matching `+soft-float`. Recent `rustc` refuses `+soft-float` on x86 without it |

Each entry in `features` switches one LLVM CPU feature on or off:

| Prefix | Meaning | Example |
|--------|---------|---------|
| `-` | Off: LLVM never emits these instructions or uses these registers | `-mmx` = no MMX |
| `+` | On | `+soft-float` = do float math in software, not on the FPU |

With `cpu: i486`, MMX and SSE are already off, because the 486 doesn't have them. So
`-mmx,-sse,-sse2` change nothing today. They are a safeguard: if `cpu` is ever raised (for example
to `pentium4`), the kernel still won't touch registers that interrupt handlers would have to save.

### Memory layout

`data-layout` describes sizes and alignments to LLVM. `rustc` checks that it matches what LLVM
expects for `llvm-target`, so it is copied, not invented.

`e-m:e-p:32:32-p270:32:32-p271:32:32-p272:64:64-i128:128-f64:32:64-f80:32-n8:16:32-S128`

| Part | Meaning |
|------|---------|
| `e` | Little-endian |
| `m:e` | ELF symbol name mangling |
| `p:32:32` | Pointers are 32 bits, 32-bit aligned |
| `p270:…`, `p271:…`, `p272:…` | Special address spaces LLVM uses for mixed 32/64-bit pointers; unused here |
| `i128:128` | `i128` is 128-bit aligned |
| `f64:32:64` | `f64` needs 32-bit alignment, prefers 64 |
| `f80:32` | The x87 80-bit float is 32-bit aligned (unused, we have soft float) |
| `n8:16:32` | Native integer register widths: 8, 16 and 32 bits |
| `S128` | The stack is kept 128-bit (16-byte) aligned |

### Operating system and panics

| Field | Value | Meaning |
|-------|-------|---------|
| `os` | `none` | No OS underneath. Sets `cfg(target_os = "none")`; there is no `std` for this target |
| `panic-strategy` | `abort` | No stack unwinding: a panic calls our `#[panic_handler]`, which never returns |
| `disable-redzone` | `true` | Code may not use memory below `ESP` as scratch space, because an interrupt pushes onto the stack at any moment and would overwrite it. 32-bit x86 has no red zone anyway; this makes it explicit |
| `stack-probes` | `inline` | Functions with large stack frames touch each 4 KiB page as they grow the stack, so an overflow hits the guard page (step 9) instead of jumping past it |

### Linking

The kernel is one static ELF that Multiboot loads at a fixed physical address (1 MiB). Nothing
runs before it to fix up addresses or load shared libraries, so everything dynamic is turned off.

| Field | Value | Meaning |
|-------|-------|---------|
| `linker` | `rust-lld` | LLD, the linker bundled with Rust. No system `gcc` or `ld` is needed |
| `linker-flavor` | `gnu-lld` | LLD runs in GNU `ld` mode, so it accepts a GNU linker script (step 1) |
| `executables` | `true` | Binary crates may be built for this target, not only libraries |
| `relocation-model` | `static` | Code uses absolute addresses; no relocations are left for load time |
| `position-independent-executables` | `false` | Not a PIE: the kernel runs at the address it was linked for |
| `static-position-independent-executables` | `false` | Same, for static binaries |
| `relro-level` | `off` | RELRO (read-only relocations) needs a dynamic loader to apply it; there is none |
| `crt-objects-fallback` | `"false"` | Don't link C runtime start files (`crt1.o` etc.); our own `_start` is the entry point |
| `plt-by-default` | `false` | No PLT (procedure linkage table), which only exists for calls into shared libraries |

## Checking the result

| Check | Command |
|-------|---------|
| No Pentium-or-later instructions | `objdump -d <kernel> \| grep -E 'cmov\|cmpxchg8b\|rdtsc\|cpuid'` should print nothing |
| ELF is 32-bit x86, static | `readelf -h <kernel>` shows `ELF32`, `Intel 80386`, type `EXEC` |
| The spec rustc actually uses | `rustc -Z unstable-options --print target-spec-json --target i486-os.json` |
