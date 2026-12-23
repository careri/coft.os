# Toolchain

Everything needed to compile the kernel and boot it in an emulator (roadmap step 0).

## Prerequisites

| Tool | Why | Install (Debian/Ubuntu) |
|------|-----|-------------------------|
| `rustup` | Installs the pinned nightly Rust automatically | <https://rustup.rs> |
| `qemu-system-i386` | Emulates the 486 PC | `apt install qemu-system-x86` |
| `gdb` | Source-level debugging through QEMU's gdb stub | `apt install gdb` |
| `python3` | Runs [`run.py`](../../run.py) | usually preinstalled |
| `objdump`, `readelf` | Inspect the kernel ELF | `apt install binutils` |

## Files

| File | Purpose | Doc |
|------|---------|-----|
| [`rust-toolchain.toml`](../../rust-toolchain.toml) | Pins the nightly Rust version and its components | [rust-toolchain.md](rust-toolchain.md) |
| [`i486-os.json`](../../i486-os.json) | Custom target: a bare-metal 486 | [target-spec.md](target-spec.md) |
| [`.cargo/config.toml`](../../.cargo/config.toml) | Makes cargo use the target and build `core` from source | [cargo-config.md](cargo-config.md) |
| [`Cargo.toml`](../../Cargo.toml), [`Cargo.lock`](../../Cargo.lock), [`kernel/`](../../kernel) | The workspace and the kernel crate | [workspace.md](workspace.md) |
| [`run.py`](../../run.py) | Boots a kernel ELF in QEMU | [run-py.md](run-py.md) |
| [`tools/check_elf.py`](../../tools/check_elf.py) | Checks the kernel ELF: 32-bit, loaded at 1 MiB, entry `_start`, 486 instructions only | [check-elf.md](check-elf.md) |
| [`tools/test_boot.py`](../../tools/test_boot.py) | Boots in QEMU, checks in gdb that `kmain` runs with the Multiboot magic | [test-boot.md](test-boot.md) |
| [`.gitignore`](../../.gitignore) | Keeps `target/` (build output) and `tmp/` (local notes) out of git | — |

## Build flow

```mermaid
flowchart LR
    tc["rust-toolchain.toml<br/>(which nightly)"] --> cargo
    cfg[".cargo/config.toml<br/>(target, build-std)"] --> cargo
    spec["i486-os.json<br/>(the machine)"] --> cargo
    ws["Cargo.toml + kernel/"] --> cargo
    cargo["cargo build"] --> std["core, compiler_builtins, alloc<br/>built from rust-src"]
    std --> out["target/i486-os/debug/kernel"]
    out --> run["run.py"] --> qemu["qemu-system-i386 -cpu 486"]
```
