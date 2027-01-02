# I/O ports: `port.rs`

[`kernel/src/port.rs`](../../kernel/src/port.rs) wraps the two instructions that talk to old PC
devices.

The x86 has two address spaces. Memory is reached with `mov`. The **I/O space** is a separate 64 KiB
range of *ports*, reached only with `in` and `out`. Devices from the original PC design live there.

| Port(s) | Device | Used from |
|---------|--------|-----------|
| 0x3F8–0x3FF | COM1 serial port (16550 UART) | step 3 ([serial.md](serial.md)) |
| 0x20–0x21, 0xA0–0xA1 | The two 8259 interrupt controllers (PIC) | step 7 |
| 0x40–0x43 | 8253/8254 timer (PIT) | step 7 |
| 0x60, 0x64 | PS/2 keyboard controller | step 7 |
| 0x3D4–0x3D5 | VGA CRT controller (hardware cursor) | not used yet |
| 0xF4 | QEMU's `isa-debug-exit` device | step 4 |
| 0x1F0–0x1F7, 0x3F6 | Primary ATA (IDE) channel ([ata.md](ata.md)) | step 13f |

| Function | Instruction | Meaning |
|----------|-------------|---------|
| `outb(port, value)` | `out dx, al` | Write one byte to a port |
| `inb(port) -> u8` | `in al, dx` | Read one byte from a port |
| `insw(port, &mut [u8])` | `rep insw` | Read `len / 2` 16-bit values from a port into the buffer: an ATA sector |
| `outsw(port, &[u8])` | `rep outsw` | Write `len / 2` 16-bit values from the buffer to a port: an ATA sector (step 17) |

`rep outsw` reads from DS:ESI, but LLVM keeps ESI for itself on i386 and refuses it as an `asm!`
operand. So the pointer comes in any register, `xchg esi, {source}` swaps it in (the register now
holds ESI's old value), and `mov esi, {source}` puts the old value back after the copy.

All are `unsafe`: what a port does depends on the device. A write can reprogram hardware, and even
a read can have side effects (reading a UART's data port removes the byte from its buffer).

The `asm!` options tell the compiler what the instruction does *not* do, so it can optimise around
it: `nomem` (no memory access), `nostack` (no stack use), `preserves_flags` (EFLAGS unchanged).

Port I/O is allowed in ring 0. In ring 3 (step 12) `in`/`out` raise #GP, because the kernel keeps
the I/O privilege level (IOPL) at 0.
