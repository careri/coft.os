# Toolchain

Everything needed to compile the kernel and boot it in an emulator (step 0 in
[steps.md](../steps.md)).

## Prerequisites

| Tool | Why | Install (Debian/Ubuntu) |
|------|-----|-------------------------|
| `rustup` | Installs the pinned nightly Rust automatically | <https://rustup.rs> |
| `qemu-system-i386` | Emulates the 486 PC | `apt install qemu-system-x86` |
| `gdb` | Source-level debugging through QEMU's gdb stub; used by `test_boot.py` | `apt install gdb` |
| `python3` | Runs `run.py` and the tools | usually preinstalled |
| `objdump`, `readelf`, `nm` | Used by `check_elf.py` to inspect the kernel ELF | `apt install binutils` |

## Files

| File | Purpose | Doc |
|------|---------|-----|
| [`rust-toolchain.toml`](../../rust-toolchain.toml) | Pins the nightly Rust version and its components | [rust-toolchain.md](rust-toolchain.md) |
| [`i486-os.json`](../../i486-os.json) | Custom target: a bare-metal 486 | [target-spec.md](target-spec.md) |
| [`.cargo/config.toml`](../../.cargo/config.toml) | Makes cargo use the target, build `core` from source, and boot via `run.py` | [cargo-config.md](cargo-config.md) |
| [`Cargo.toml`](../../Cargo.toml), [`Cargo.lock`](../../Cargo.lock) | The workspace | [workspace.md](workspace.md) |
| [`run.py`](../../run.py) | Checks a kernel ELF, builds and checks the user programs, packs them into a tar disk image, then boots it in QEMU with the image as its IDE disk | [run-py.md](run-py.md) |
| [`tools/check_elf.py`](../../tools/check_elf.py) | Checks the kernel ELF: 32-bit, loaded at 1 MiB, entry `_start`, the higher-half layout, Multiboot header, 486 instructions only; with `--user` the user programs | [check-elf.md](check-elf.md) |
| [`tools/test_run.py`](../../tools/test_run.py) | Unit tests for `run.py`: QEMU options, test mode | [run-py.md](run-py.md#unit-tests) |
| [`tools/test_check_elf.py`](../../tools/test_check_elf.py) | Unit tests for `check_elf.py` | [check-elf.md](check-elf.md#unit-tests) |
| [`tools/qemu_session.py`](../../tools/qemu_session.py) | Shared by the boot tests: start QEMU paused, run gdb, read COM1, always stop QEMU | [qemu-session.md](qemu-session.md) |
| [`tools/test_qemu_session.py`](../../tools/test_qemu_session.py) | Unit tests for the gdb stop-reason detection and the monitor's answers | [qemu-session.md](qemu-session.md#unit-tests) |
| [`tools/test_boot.py`](../../tools/test_boot.py) | Boots in QEMU, checks in gdb that `kmain` runs with the Multiboot magic | [test-boot.md](test-boot.md) |
| [`tools/test_output.py`](../../tools/test_output.py) | Boots in QEMU, checks `kmain`'s lines on COM1 and in VGA memory | [test-output.md](test-output.md) |
| [`tools/test_keyboard.py`](../../tools/test_keyboard.py) | Boots in QEMU, types keys through the monitor, checks the answer and the uptime | [test-keyboard.md](test-keyboard.md) |
| [`tools/test_command_line.py`](../../tools/test_command_line.py) | Boots in QEMU, types commands over COM1 and the keyboard, checks the answers, `reboot` and `halt` | [test-command-line.md](test-command-line.md) |
| [`tools/test_tasks.py`](../../tools/test_tasks.py) | Boots in QEMU: `count 20` prints from two tasks interleaved by the timer, `ps` during and after, Ctrl+T at the prompt, the uptime keeps growing | [test-tasks.md](test-tasks.md) |
| [`tools/test_user.py`](../../tools/test_user.py) | Boots in QEMU: `run` each user program; hello prints, badptr gets −EFAULT, cli/port/kmem are killed, the kernel goes on | [test-user.md](test-user.md) |
| [`tools/test_shell.py`](../../tools/test_shell.py) | Boots in QEMU: `run sh`, then lines at the shell's prompt: programs, exit codes, errors, Ctrl+C, Ctrl+T while `spin` runs, Backspace, `help`, `exit` | [test-shell.md](test-shell.md) |
| [`tools/test_paging.py`](../../tools/test_paging.py) | Boots in QEMU: the kernel runs high, a stack overflow into the guard page gives a logged #DF, `peek` of an unmapped page a logged #PF | [test-paging.md](test-paging.md) |
| [`tools/viz/`](../../tools/viz) | The boot visualiser: start page, recorded replay, live control of QEMU | [visualiser.md](visualiser.md) |
| [`.gitignore`](../../.gitignore) | Keeps `target/` (build output), `tmp/` (local notes) and `__pycache__/` out of git | — |

## Build flow

```mermaid
flowchart LR
    tc["rust-toolchain.toml<br/>(which nightly)"] --> cargo
    cfg[".cargo/config.toml<br/>(target, build-std, runner)"] --> cargo
    spec["i486-os.json<br/>(the machine)"] --> cargo
    ws["Cargo.toml + kernel/ + user/"] --> cargo
    cargo["cargo build"] --> std["core, compiler_builtins, alloc<br/>built from rust-src"]
    std --> out["target/i486-os/debug/kernel"]
    out --> run["run.py"] --> check["check_elf.py"] --> qemu["qemu-system-i386 -cpu 486"]
```
