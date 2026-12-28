# `print!`, `println!` and panic messages: `console.rs`

[`kernel/src/console.rs`](../../kernel/src/console.rs) ties the two outputs together.

## Macros

| Macro | Screen | COM1 | Use for |
|-------|--------|------|---------|
| `print!` / `println!` | yes | yes | Normal messages |
| `serial_print!` / `serial_println!` | no | yes | Log detail that would clutter the screen (in [serial.md](serial.md)) |

They take the same format strings as `std`'s macros: `println!("info at {addr:#010x}")`.
`format_args!` builds the text without a heap, so they work from step 3 on.

```mermaid
flowchart LR
    m["println!(...)"] --> fa["format_args!"] --> p["console::_print"]
    p --> v["vga::WRITER.lock()<br/>0xB8000"]
    p --> s["serial::COM1_PORT.lock()<br/>port 0x3F8"]
```

`#[macro_export]` puts the macros at the crate root, so every module can use them without an import.

## Panic messages

The panic handler in [`main.rs`](../../kernel/src/main.rs) runs `cli`, prints
`KERNEL PANIC: <location>: <message>` with `console::panic_print`, then halts.

`panic_print` must not wait for a lock. If the panic happened in the middle of a `println!`, that
lock is held by code that will never run again, and `lock()` would spin forever.

| Writer | Lock free | Lock held |
|--------|-----------|-----------|
| Screen | Use `WRITER`, switch to white on red | `vga::Writer::for_panic()`: a second writer on the text buffer (it starts at the top left, over old text) |
| COM1 | Use `COM1_PORT` | `serial::SerialPort::for_panic()`: a second handle on COM1 (already initialised) |

The fallbacks live in `vga` and `serial` and use their private `BUFFER` and `COM1` constants, so
when an address changes (the VGA buffer moves to 0xC00B8000 at step 9) the panic path follows.

Example (forced by setting `magic` to 0 in gdb):

```
KERNEL PANIC: panicked at kernel/src/main.rs:28:9:
not started by a Multiboot loader: EAX = 0x00000000, expected 0x2badb002
```

## What `kmain` prints now

| Line | Where |
|------|-------|
| `GDT loaded: CS=0x08 DS=0x10` (from [gdt.md](gdt.md)) | COM1, before everything else |
| `IDT loaded: exceptions 0-31, IRQs 32-47, TSS 0x28, double-fault task 0x30` (from [interrupts.md](interrupts.md)) | COM1 |
| `Hello from kmain` | screen row 0 and COM1 |
| `Multiboot info at 0x00009500` | screen row 1 and COM1 |
| `Time (RTC, UTC): 2026-12-27 11:54:43` (from [rtc.md](rtc.md); `Time: RTC not ready` if the clock does not answer) | screen row 2 and COM1 |
| `(this line goes to COM1 only)` | COM1 |
| `interrupts on: PIT 100 Hz, keyboard` (after `boot_done`, [interrupts.md](interrupts.md#turning-interrupts-on-the-idle-loop)) | COM1 |
| ` uptime 12 s ` (once a second, [pit.md](pit.md)) | screen row 24, the status row, right-aligned, black on light grey |

[`tools/test_output.py`](../toolchain/test-output.md) checks the lines up to `boot_done`;
[`tools/test_keyboard.py`](../toolchain/test-keyboard.md) the uptime and the echo.

## Typed keys: `console::echo`

The idle loop hands each decoded key ([keyboard.md](keyboard.md)) to `echo`, which writes it to
both outputs:

| Key | Screen | COM1 |
|-----|--------|------|
| A character | the character | the character |
| Enter | new line | `\n` |
| Backspace | 0x08: the cursor moves back one cell and blanks it (not past the start of the row) | `\x08 \x08`: back, overwrite with a space, back (what a terminal expects) |
| Tab | a space (the screen has no tab stops) | a space |
| Ctrl + letter | `^C`, `^D`, ... | the same |
| Escape, arrows | nothing | nothing |
