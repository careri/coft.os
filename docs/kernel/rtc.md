# Real-time clock (`kernel/src/rtc.rs`)

Every PC has a battery-backed clock chip, the CMOS real-time clock (RTC, originally a Motorola
MC146818). It keeps the date and time while the machine is off. QEMU's follows the host clock in
UTC (its default `-rtc base=utc`). `kmain` reads it once and prints:

```
Time (RTC, UTC): 2026-12-27 11:54:43
```

## Ports and registers

The chip has a small RAM ("CMOS"), reached through two I/O ports ([ports.md](ports.md)): write a
register number to 0x70, then read the value from 0x71.

| Register | Holds |
|----------|-------|
| 0x00, 0x02, 0x04 | Seconds, minutes, hours |
| 0x07, 0x08, 0x09 | Day of month, month, year (two digits) |
| 0x0A (status A) | Bit 7 UIP (Update In Progress): the chip is updating the time registers |
| 0x0B (status B) | Bit 1: 24-hour mode (else 12-hour). Bit 2: binary values (else BCD) |

Bit 7 of the number written to 0x70 also disables the NMI (Non-Maskable Interrupt). `rtc.rs` always
sets it, so the NMI stays off as the firmware left it.

## Reading it safely

```mermaid
flowchart TD
    W["wait while status A bit 7 (UIP) is set"] --> R["read the six time registers"]
    R --> W2["wait for UIP again, read all six again"]
    W2 --> S{"both reads the same?"}
    S -->|yes| C["convert with status B"]
    S -->|"no: an update came between"| W2
```

| Problem | Handling |
|---------|----------|
| The chip updates once a second; a read during the update can be half old, half new | Wait while UIP is set |
| An update can still start between two register reads (59 seconds, then the next minute's 00) | Read all six until two reads in a row agree (at most 10 reads) |
| BCD: 0x59 means 59 | Status B bit 2 clear → convert each value: high nibble × 10 + low nibble |
| 12-hour mode: PM is bit 7 of the hours | Status B bit 1 clear → 12 AM is 0, 12 PM is 12, other PM hours + 12 |
| The year register has two digits | 2000 + year. The century register is not standard |
| No clock, or UIP never clears | After 1 000 000 polls, `read()` gives `None`; `kmain` prints `Time: RTC not ready` |

## Unix time (step 17)

ext2 stores times as seconds since 1970-01-01 00:00 UTC. Reading the chip is slow (the wait for
UIP), so the time is read once:

| Function | What |
|----------|------|
| `DateTime::unix_seconds()` | The date as Unix seconds: the days of the years since 1970 (leap years: divisible by 4, not by 100 unless by 400), of the months before, the day, then the time. Years 1970–2105 (a `u32`) |
| `remember_boot_time()` | Once, in `kmain` after `tasks::init`: the RTC's Unix time less the uptime, kept as the time at tick 0 |
| `now()` | The boot time plus the ticks since divided by 100 ([pit.md](pit.md)); 0 if there was no clock. Used for an inode's atime, mtime, ctime and dtime ([ext2.md](ext2.md#writing-step-17)) |

The test `unix_seconds_count_leap_years` checks 1970-01-01 (0), 2000-03-01 (after a leap day
of a year divisible by 400) and a date in 2027.

## Limits

| Limit | Effect |
|-------|--------|
| No lock around ports 0x70/0x71 | Fine with one CPU: `read()` runs at boot only (the time line, `remember_boot_time`). An RTC interrupt handler must share a lock with it |
| UTC only | QEMU's `-rtc base=localtime` would make it local time; the label and the inode times would then be wrong |
| Drift | `now()` counts PIT ticks; a run of hours may drift from the RTC by seconds |

## Checks

[`tools/test_output.py`](../toolchain/test-output.md) checks the line on COM1 and on screen row 2,
and that the time is within 10 seconds of the host's UTC clock. Measured: equal to the second.

QEMU gives BCD and 24-hour mode only, so the other branches of `convert` are covered by kernel
tests (`cargo test`, see [testing.md](testing.md)): all four modes, including 12 AM and 12 PM.
