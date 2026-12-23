# Serial output: `serial.rs`

[`kernel/src/serial.rs`](../../kernel/src/serial.rs) drives COM1, the first serial port. QEMU's
`-serial stdio` connects COM1 to the terminal where `run.py` runs, so this is the kernel's log: it
needs no screen, it scrolls back, and test scripts can read it.

## The 16550 UART

Every PC has (or emulates) 16550-compatible serial ports: UART chips (Universal Asynchronous
Receiver-Transmitter) that turn bytes into bits on a wire. COM1 has 8 registers at I/O ports
0x3F8–0x3FF (see [ports.md](ports.md)).

| Offset | Register | Use here |
|--------|----------|----------|
| 0 | Data (with DLAB = 1: divisor low byte) | Write a byte to send it |
| 1 | Interrupt enable (with DLAB = 1: divisor high byte) | 0: no interrupts, we poll |
| 2 | FIFO control | Turn on and clear the 16-byte buffers |
| 3 | Line control | Data format; bit 7 is DLAB |
| 4 | Modem control | DTR, RTS, OUT2 lines on |
| 5 | Line status | Bit 5: ready to accept a byte |

DLAB (Divisor Latch Access Bit) switches registers 0 and 1 to the baud rate divisor, so the same
ports serve two purposes.

## `init()`: the setup sequence

| Step | Write | Effect |
|------|-------|--------|
| 1 | interrupt enable ← 0x00 | No interrupts (polling only) |
| 2 | line control ← 0x80 | DLAB on |
| 3 | divisor ← 1 | 115200 / 1 = 115200 baud |
| 4 | line control ← 0x03 | 8 data bits, no parity, 1 stop bit ("8N1"); DLAB off |
| 5 | FIFO control ← 0xC7 | FIFOs on, both cleared |
| 6 | modem control ← 0x0B | DTR, RTS, OUT2 on |

In QEMU the baud rate makes no difference; on real hardware both ends must agree.

## Sending

`write_byte` waits until line status bit 5 says the transmit register is empty, then writes the
byte to the data register. `write_str` (the `fmt::Write` trait) sends `\r\n` for every `\n`,
because terminals need the carriage return to go back to column 0.

## API

| Item | Use |
|------|-----|
| `serial::init()` | Called first thing in `kmain` |
| `serial_print!` / `serial_println!` | Like `print!`, but COM1 only. For log noise that shouldn't clutter the screen |
| `COM1_PORT: SpinLock<SerialPort>` | The shared port (see [spin-lock.md](spin-lock.md)) |

`print!` and `println!` write to COM1 *and* the screen (see [console.md](console.md)).
