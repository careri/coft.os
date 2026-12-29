# Screen output: `vga.rs`

[`kernel/src/vga.rs`](../../kernel/src/vga.rs) writes text to the screen through the VGA text
buffer.

## VGA text mode

At boot the BIOS leaves the video card in text mode 3: 80 columns × 25 rows. The card draws the
screen from memory at physical address **0xB8000** (virtual 0xC00B8000 from step 9) (see [memory-map.md](memory-map.md)), many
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
| `write_byte` | `\n` starts a new line, `\r` returns to column 0, 0x08 (backspace) moves one cell back on the row and blanks it, printable ASCII is written at the cursor. Other bytes (control characters, UTF-8 parts) show as a block (0xFE) |
| Wrapping | Writing past column 79 continues on the next row |
| Scrolling | Text uses rows 0–23 (`TEXT_ROWS` = 24). A new line on row 23 copies rows 1–23 up by one and blanks row 23; row 24 stays |
| Status row | Row 24 (`STATUS_ROW`). `vga::status(format_args!(...))` writes the text right-aligned, black on light grey (`STATUS_ATTRIBUTE`), and blanks the rest of the row. `write_at` writes there without moving the cursor. The idle loop shows the uptime ([pit.md](pit.md)) |
| `clear()` | Blanks the screen (spaces in the current attribute) and moves the cursor home. `vga::init()` calls it, removing the BIOS messages |
| `clear_text()` | Blanks rows 0–23 and moves the cursor home; the status row stays (the `clear` command) |
| Volatile access | `read_volatile` / `write_volatile`. The compiler can't see that the video card reads this memory, and could otherwise drop "useless" writes |
| `WRITER: SpinLock<Writer>` | The shared writer (see [spin-lock.md](spin-lock.md)) |

## The hardware cursor

The blinking cursor is drawn by the card at the cell in CRTC registers 0x0E (high byte) and 0x0F
(low byte) of row × 80 + column, written through the index port 0x3D4 and the data port 0x3D5.
`update_cursor()` sets it to the writer's position: four port writes, so `console::_print` calls it
once per `print!`, not per byte. `status()` does not move it, and a writer on a test buffer never
touches it.

From step 9 `BUFFER` is virtual 0xC00B8000: physical 0xB8000 through the direct map
([paging.md](paging.md)), also mapped by the boot page table from `kmain`'s first line. `WRITER`
and the panic fallback `Writer::for_panic()` both use it. Tools that read the screen through gdb
use 0xC00B8000; the QEMU monitor's `xp` reads physical 0xB8000.
