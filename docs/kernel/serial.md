# The serial port: `serial.rs`

[`kernel/src/serial.rs`](../../kernel/src/serial.rs) drives COM1, the first serial port. QEMU's
`-serial stdio` connects COM1 to the terminal where `run.py` runs, so this is the kernel's log: it
needs no screen, it scrolls back, and test scripts can read it. From step 7b it also receives:
what is typed in that terminal goes to the [command line](command-line.md).

## The 16550 UART

Every PC has (or emulates) 16550-compatible serial ports: UART chips (Universal Asynchronous
Receiver-Transmitter) that turn bytes into bits on a wire. COM1 has 8 registers at I/O ports
0x3F8–0x3FF (see [ports.md](ports.md)).

| Offset | Register | Use here |
|--------|----------|----------|
| 0 | Data (with DLAB = 1: divisor low byte) | Write a byte to send it; read a received byte |
| 1 | Interrupt enable (with DLAB = 1: divisor high byte) | Bit 0: IRQ4 while a received byte waits (from `enable_receive`) |
| 2 | FIFO control | Turn on and clear the 16-byte buffers; the receive interrupt level |
| 3 | Line control | Data format; bit 7 is DLAB |
| 4 | Modem control | DTR, RTS, OUT2 lines on. OUT2 gates the UART's interrupt to the PIC on a PC; bit 4 is loopback (the test) |
| 5 | Line status | Bit 0: a received byte waits; bit 1: overrun (a byte was lost); bit 5: ready to accept a byte |

DLAB (Divisor Latch Access Bit) switches registers 0 and 1 to the baud rate divisor, so the same
ports serve two purposes.

## `init()`: the setup sequence

| Step | Write | Effect |
|------|-------|--------|
| 1 | interrupt enable ← 0x00 | No interrupts yet (see [Receiving](#receiving)) |
| 2 | line control ← 0x80 | DLAB on |
| 3 | divisor ← 1 | 115200 / 1 = 115200 baud |
| 4 | line control ← 0x03 | 8 data bits, no parity, 1 stop bit ("8N1"); DLAB off |
| 5 | FIFO control ← 0x07 | FIFOs on, both cleared, receive interrupt at 1 byte (0xC7 would wait for 14 bytes, or 4 character times: a delay per typed key) |
| 6 | modem control ← 0x0B | DTR, RTS, OUT2 on |

In QEMU the baud rate makes no difference; on real hardware both ends must agree.

## Sending

`write_byte` waits until line status bit 5 says the transmit register is empty, then writes the
byte to the data register. `write_str` (the `fmt::Write` trait) sends `\r\n` for every `\n`,
because terminals need the carriage return to go back to column 0.

## Receiving

```mermaid
flowchart LR
    term["terminal or socket"] --> fifo["UART receive FIFO<br/>16 bytes"]
    fifo -->|"IRQ4 (vector 36)"| irq["serial::interrupt()<br/>read while LSR bit 0"]
    irq --> ring["INPUT: RingBuffer&lt;256&gt;"]
    ring --> idle["idle loop: pop<br/>input::SerialDecoder"]
```

| Part | What | Why |
|------|------|-----|
| `enable_receive()` | After `pic::init`, before `sti`: read out what is waiting, then interrupt enable ← 0x01 | A byte received earlier would hold IRQ4 high; `pic::init` forgets that edge, so no interrupt would come again (the keyboard's problem in step 7). With interrupts enabled only now, nothing can be left over |
| `interrupt()` | Reads line status and data with `inb` directly, not through `COM1_PORT` | Interrupt handlers take no locks ([interrupts.md](interrupts.md#the-irq-handler-irqhandle)) |
| Drain limit | 32 bytes a call, more than the FIFO's 16 | A drain that stops with data left keeps IRQ4 high: the same dead line |
| `INPUT` | 256 bytes, the [ring buffer](keyboard.md#the-ring-buffer) also used by the keyboard | A full ring drops the byte |
| `OVERRUNS` | Line status bit 1, counted | A minimum: reading the line status clears the bit, and the send path reads it too (and counts it as well) |
| `pop()` | For the idle loop | |

What the bytes mean (CR, DEL, ESC sequences) is decided by `input::SerialDecoder`
([command-line.md](command-line.md#keys-from-com1)).

## API

| Item | Use |
|------|-----|
| `serial::init()` | Called first thing in `kmain` |
| `serial::enable_receive()` | In `kmain` after `pic::init` and `keyboard::init` |
| `serial::pop()` | The next received byte |
| `serial_print!` / `serial_println!` | Like `print!`, but COM1 only. For log noise that shouldn't clutter the screen |
| `COM1_PORT: SpinLock<SerialPort>` | The shared port (see [spin-lock.md](spin-lock.md)) |

`print!` and `println!` write to COM1 *and* the screen (see [console.md](console.md)).

## Tests

| Test | Checks |
|------|--------|
| `a_received_byte_raises_irq4_and_lands_in_the_input` | Loopback mode (modem control bit 4): two bytes sent come back, raise IRQ4 (`sti; hlt; cli`) and are popped in order. While in loopback nothing reaches the terminal, so the test collects first, restores modem control, and asserts last. On a real PC loopback also disconnects OUT2, so the interrupt part holds for QEMU only |
| [`test_command_line.py`](../toolchain/test-command-line.md) | Commands typed over COM1 get their answers |
