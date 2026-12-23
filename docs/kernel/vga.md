# Screen output: `vga.rs`

[`kernel/src/vga.rs`](../../kernel/src/vga.rs) writes text to the screen through the VGA text
buffer.

## VGA text mode

At boot the BIOS leaves the video card in text mode 3: 80 columns × 25 rows. The card draws the
screen from memory at physical address **0xB8000** (see [memory-map.md](memory-map.md)), many
times a second. Writing to that memory changes the screen; no I/O ports are needed.

Each cell is 2 bytes (one `u16`), row by row: cell (row, column) is at `0xB8000 + 2 × (row × 80 + column)`.

```
 byte 0: character          byte 1: attribute
 ┌───────────────────┐      ┌───┬───────────┬───────────────┐
 │ code page 437     │      │ 7 │ 6   5   4 │ 3   2   1   0 │
 │ (= ASCII 0x20–7E) │      │ B │ background│ foreground    │
 └───────────────────┘      └───┴───────────┴───────────────┘
```

| Attribute | Looks like | Used for |
|-----------|------------|----------|
| `0x07` | Light grey on black | Normal text (`DEFAULT_ATTRIBUTE`) |
| `0x4F` | White on red | Panic messages |

Bit 7 (B) means blink by default. The 16 colours are the `Color` enum.

## The writer

| Item | Detail |
|------|--------|
| `Writer` | Holds the cursor (`row`, `column`), the current attribute and the buffer pointer |
| `write_byte` | `\n` starts a new line, `\r` returns to column 0, printable ASCII is written at the cursor. Other bytes (control characters, UTF-8 parts) show as a block (0xFE) |
| Wrapping | Writing past column 79 continues on the next row |
| Scrolling | A new line on the last row copies rows 1–24 up by one and blanks row 24 |
| `clear()` | Blanks the screen (spaces in the current attribute) and moves the cursor home. `vga::init()` calls it, removing the BIOS messages |
| Volatile access | `read_volatile` / `write_volatile`. The compiler can't see that the video card reads this memory, and could otherwise drop "useless" writes |
| `WRITER: SpinLock<Writer>` | The shared writer (see [spin-lock.md](spin-lock.md)) |

The blinking hardware cursor is not moved; it stays where the BIOS left it.

From step 9 the buffer moves to virtual 0xC00B8000 (the higher half); only the `BUFFER` constant
changes. `WRITER` and the panic fallback `Writer::for_panic()` both use it.
