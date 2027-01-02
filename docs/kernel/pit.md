# The timer: `pit.rs`

[`kernel/src/pit.rs`](../../kernel/src/pit.rs) programs the Programmable Interval Timer (an Intel
8253/8254, PIT) so IRQ0 fires 100 times a second, and counts those interrupts. From step 11 the
same tick drives the scheduler.

## How the chip counts

The PIT has three channels, each a 16-bit down-counter clocked at 1.193182 MHz (a third of the
original PC's 3.58 MHz video crystal):

| Channel | Port | Wired to |
|---------|------|----------|
| 0 | 0x40 | IRQ0: the one used here |
| 1 | 0x41 | DRAM refresh on old PCs; unused |
| 2 | 0x42 | the PC speaker |
| command | 0x43 | selects a channel, its access mode and its operating mode |

In mode 2 (*rate generator*) channel 0 counts down from a divisor, pulses its output when it
reaches 1, reloads and goes on. So IRQ0 comes 1193182 / divisor times a second. The BIOS leaves
divisor 65536 (written as 0): 18.2 Hz.

## What `init` writes

| Port | Value | Meaning |
|------|-------|---------|
| 0x43 | `0b00_11_010_0` (0x34) | channel 0; access low byte then high byte; mode 2; binary (not BCD) |
| 0x40 | 11932 & 0xFF | divisor, low byte |
| 0x40 | 11932 >> 8 | divisor, high byte |

| Constant | Value | Why |
|----------|-------|-----|
| `HZ` | 100 | 10 ms a tick: fine enough for an uptime and a scheduler, few enough interrupts to keep the idle CPU asleep |
| `DIVISOR` | 11932 (1193182 / 100, rounded) | Gives 99.998 Hz: the uptime runs 0.002 % slow, under 2 s a day |

`kmain` calls `pit::init()` after `pic::init()`, with interrupts off; the first tick arrives after
`sti`.

## Ticks and uptime

| Item | What |
|------|------|
| `TICKS: AtomicU32` | Timer interrupts since `init`. `tick()`, called from `irq::handle` for IRQ0, adds 1 and returns the new count (for `view::tick`) |
| 32 bits | A 64-bit atomic needs `cmpxchg8b`, which the 486 lacks (Pentium onwards). At 100 Hz, 32 bits wrap after 497 days |
| `Relaxed` ordering | One CPU, and nothing else is published with the count |

The `uptime` command ([command-line.md](command-line.md)) prints seconds and ticks. The idle loop shows the uptime on the screen's status row once a second (`uptime N s`, row 24:
[vga.md](vga.md), [interrupts.md](interrupts.md#turning-interrupts-on-the-idle-loop)).

## Tests

| Test | Checks |
|------|--------|
| `channel_0_runs_in_mode_2` | The read-back command (0xE2) returns channel 0's status byte: access 3, mode 2, binary |
| `the_count_stays_below_the_divisor` | A latched count (command 0x00) is below 11932, so the divisor took |
| `ticks_arrive` | `sti; hlt` until `TICKS` has grown by 3, then `cli`: IRQ0 reaches `tick` through the PIC and the IDT |
| [`test_keyboard.py`](../toolchain/test-keyboard.md) | The status row's uptime grows by 2–4 in 3 s of host time |
