# `run.py`: boot the kernel in QEMU

[`run.py`](../../run.py) starts `qemu-system-i386` as a 486 PC with a kernel ELF loaded. It prints
the full QEMU command line to stderr before running it, then returns QEMU's exit code.

## Usage

| Command | Effect |
|---------|--------|
| `./run.py <kernel>` | Boot in a QEMU window; serial output (COM1) in this terminal |
| `./run.py <kernel> --headless` | No window; serial and the QEMU monitor share this terminal |
| `./run.py <kernel> --gdb` | Start paused and wait for gdb on port 1234 |
| `./run.py <kernel> --trace` | Log every interrupt and CPU reset to stderr |

The flags combine, e.g. `--headless --gdb`. Cargo uses it as the runner, so `cargo run -- <flags>`
calls it with the built ELF; `cargo test` will too from step 4 (see [cargo-config.md](cargo-config.md)).

## QEMU options it uses

| Option | Meaning |
|--------|---------|
| `-cpu 486` | Emulate a 486. Pentium-and-later instructions fault with #UD (invalid opcode), which catches a wrong target setting |
| `-m 32M` | 32 MiB of RAM, plenty for this OS and small enough to keep memory maps readable |
| `-kernel <elf>` | QEMU's built-in Multiboot 1 loader: reads the Multiboot header, loads the 32-bit ELF at its physical address, and jumps to it in protected mode (step 2) |
| `-no-reboot` | Stop instead of rebooting on a triple fault, so the state stays visible |
| `-device isa-debug-exit,iobase=0xf4,iosize=0x04` | Writing value `v` to I/O port `0xf4` exits QEMU with status `(v << 1) \| 1`. Kernel tests use it to report pass or fail (step 4) |
| `-serial stdio` | COM1 goes to this terminal |
| `-display none -serial mon:stdio` | (`--headless`) no window; COM1 and the monitor share this terminal |
| `-s -S` | (`--gdb`) gdb stub on TCP port 1234 (`-s`), CPU paused at start (`-S`) |
| `-d int,cpu_reset` | (`--trace`) log interrupts and resets, the first thing to check after a triple fault |

## The QEMU monitor

The monitor inspects the emulated machine: `info registers`, `info tlb` (page mappings),
`info mem`, `x/16x 0xb8000` (dump memory), `quit`.

| Mode | How to reach it |
|------|-----------------|
| Window | `Ctrl+Alt+2` (back to the screen: `Ctrl+Alt+1`), or View → compatmonitor0 |
| `--headless` | `Ctrl+A` then `C` toggles between serial and monitor; `Ctrl+A` then `X` quits |

## Debugging with gdb

```sh
./run.py target/i486-os/debug/kernel --gdb      # terminal 1
gdb target/i486-os/debug/kernel -ex 'target remote :1234'   # terminal 2
```

In gdb: `break kmain`, `continue`, `stepi`, `info registers`, `x/8i $eip`.
