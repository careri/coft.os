# The PS/2 keyboard: `keyboard.rs`

[`kernel/src/keyboard.rs`](../../kernel/src/keyboard.rs) reads the keyboard through the 8042
keyboard controller. It does this in two halves: the interrupt handler only stores bytes, and the
idle loop decodes them.

```mermaid
flowchart LR
    key["key pressed"] --> ctl["8042: byte in port 0x60<br/>IRQ1 high"]
    ctl --> irq["IRQ1 → irq::handle<br/>keyboard::interrupt():<br/>read 0x60, push"]
    irq --> ring["SCANCODES<br/>RingBuffer&lt;64&gt;"]
    ring --> idle["idle loop: pop<br/>Decoder::feed"]
    idle --> echo["command line<br/>(command-line.md)"]
```

## The controller

| Port | Read | Used for |
|------|------|----------|
| 0x60 | the data byte (a scancode) | `interrupt`, `init` |
| 0x64 | status; bit 0 = a byte is waiting | `init` |

The controller raises IRQ1 when a byte arrives and keeps it high until port 0x60 is read. The PIC
reacts to the rising edge only, so an unread byte stops all further keyboard interrupts. Two rules
follow:

| Rule | Where | Why |
|------|-------|-----|
| Always read port 0x60, also when the ring buffer is full (the byte is then dropped and counted) | `interrupt()` | Otherwise IRQ1 stays high and the keyboard falls silent |
| But only when status bit 0 says a byte is waiting | `interrupt()` | The PIC keeps a request after the line drops (edge-triggered). A byte `init` already read can still bring one IRQ1 after `sti`; reading the empty port would push the old byte again |
| Read out whatever is waiting before `sti` (16 bytes at most) | `init()`, after `pic::init` | A key pressed during the boot leaves a byte and IRQ1 high; `pic::init` forgets that edge, so no interrupt would ever come |

## Scancode set 1

QEMU's controller translates the keyboard's codes to set 1, the IBM PC/XT set:

| Event | Bytes | Example |
|-------|-------|---------|
| Press | the key's code | `a`: 0x1E |
| Release | code + 0x80 | `a`: 0x9E |
| Extended key | 0xE0, then the code | Up: E0 48; right Ctrl: E0 1D; keypad Enter: E0 1C |
| "Fake shift" | E0 2A / E0 AA around some extended keys | ignored |
| Pause | E1 1D 45 E1 9D C5, no release | all 6 bytes skipped |

## The ring buffer

`RingBuffer<N>` (in [`ring.rs`](../../kernel/src/ring.rs); COM1's input uses it too) is a queue with one writer (the interrupt handler) and one reader (the idle loop),
without a lock: interrupt handlers never take one ([interrupts.md](interrupts.md#the-irq-handler-irqhandle)).

| Item | Detail |
|------|--------|
| `head` | Next slot to write; only the writer moves it |
| `tail` | Next slot to read; only the reader moves it |
| Counters | Both count up forever (wrapping at 2³²) and are used modulo N. N must be a power of two, so that 2³² is a multiple of N and the wrap does not skip slots (checked at compile time). `head − tail` is the fill level, so all N slots can be used |
| Order | `push` stores the byte, then `head` with `Release`; `pop` loads `head` with `Acquire`, then the byte. So the reader never sees a slot before its byte |
| Full | `push` drops the new byte and counts it in `dropped` |
| Size | 64 bytes: about 30 key presses with releases between two runs of the idle loop |

## The decoder

`Decoder::feed(code) -> Option<Key>` keeps the modifier state (`Key` is in `input.rs`, shared with
COM1's decoder) and returns a key on a press:

| State | Changed by |
|-------|------------|
| Left and right Shift | press and release of 0x2A, 0x36 |
| Ctrl | press and release of 0x1D, or E0 1D |
| Caps Lock | a press of 0x3A while it was up: a held key repeats its press code (typematic), which does not toggle again |
| After E0, inside Pause | the prefixes above |

| `Key` | From |
|-------|------|
| `Char(byte)` | Codes 0x02–0x39 through the US tables `PLAIN` and `SHIFTED`. For letters, Caps Lock inverts Shift; for other keys only Shift counts |
| `Control(letter)` | Ctrl with a letter: the lowercase letter |
| `Enter`, `Backspace`, `Tab`, `Escape` | Their keys (Enter also on the keypad) |
| `Up`, `Down`, `Left`, `Right` | The arrow keys (E0 48, 50, 4B, 4D) |

Function keys, the keypad's other keys, Alt and the lock keys other than Caps Lock give nothing.
The keyboard LEDs are not switched.

What the idle loop does with a key: [command-line.md](command-line.md).

## Tests

| Test | Checks |
|------|--------|
| `init_drains_a_byte_left_in_the_controller` | 8042 command 0xD2 puts 0x1E in the output buffer as if typed; after `init()` status bit 0 is clear |
| `letters_digits_and_releases` | Presses give characters, releases nothing |
| `shift_and_caps_lock` | Shift, Caps Lock, both together, digits under Caps Lock, a held Caps Lock toggles once |
| `control_keys` | Enter, Backspace, Tab, Escape, Ctrl + letter |
| `extended_keys` | Arrows, keypad Enter, right Ctrl |
| `ignored_sequences` | Fake shifts, Pause, unknown codes |
| `ring_buffer_order_wrap_and_full` | FIFO order across the wrap; a full buffer drops and counts |
| [`test_keyboard.py`](../toolchain/test-keyboard.md) | In QEMU: `echo hi!` typed with `sendkey` (Shift + 1 for `!`) answers `hi!` |
