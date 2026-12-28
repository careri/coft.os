# `tools/test_keyboard.py`: keyboard and timer test

[`tools/test_keyboard.py`](../../tools/test_keyboard.py) checks step 7 on a running kernel: keys
typed on the keyboard reach the command line, and the uptime on the status row grows. It types and reads the
screen through the QEMU monitor (`run.py --monitor-socket`), using the shared
[`qemu_session.py`](qemu-session.md).

```sh
cargo build && tools/test_keyboard.py
```

## How it works

```mermaid
sequenceDiagram
    participant T as test_keyboard.py
    participant G as gdb
    participant M as QEMU monitor
    participant K as kernel
    T->>G: break kernel::boot_done, continue, delete, detach
    G-->>T: Breakpoint 1 (the kernel runs on)
    K-->>T: COM1 "interrupts on: PIT 100 Hz, keyboard"
    T->>M: sendkey e, c, h, o, spc, h, i, shift-1, ret
    K-->>T: COM1 "> echo hi!", then "hi!"
    T->>M: xp /80hx 0xb8f00 (row 24)
    Note over T: 3 s
    T->>M: xp /80hx 0xb8f00
```

| Step | Detail |
|------|--------|
| Boot | Paused with the gdb stub (TCP) and the monitor socket. gdb runs to `boot_done` and *detaches* (not `kill`), so the kernel continues into `sti` and the idle loop |
| Type | After COM1 shows `interrupts on`, one `sendkey` every 0.2 s: QEMU releases each key after 100 ms |
| Read | The status row is row 24, at 0xB8000 + 24 × 160 = 0xB8F00. `xp` prints physical memory as `<address>: 0x0720 0x0775 ...`; the low byte of each cell is the character |

## Checks

| Check | Passes when |
|-------|-------------|
| `boot_done` reached | gdb printed `Breakpoint 1,` |
| COM1: `hi!` echoed | A line `hi!` within 10 s: `echo hi!` and Enter (Shift + 1 for `!`) went through IRQ1, the ring buffer, the decoder and the [command line](../kernel/command-line.md) |
| Status row: uptime shown | Both reads contain `uptime N s` |
| Status row: uptime grew | By 2 to 4 over 3 s of host time (QEMU's virtual clock follows the host's) |

On a failed check it prints COM1 and both status-row reads.

## What it cannot test

A key typed before `pic::init` leaves a byte in the keyboard controller and IRQ1 high; on real
hardware the keyboard would then stay silent ([keyboard.md](../kernel/keyboard.md#the-controller)).
This test cannot cause that:

| Reason | Detail |
|--------|--------|
| QEMU drops input while stopped | A `sendkey` while gdb holds the machine at a breakpoint is discarded, so the key cannot be placed before `pic::init` |
| QEMU's PIC is forgiving | After `pic::init` it counts the next level change from the controller as a new edge, so the next key would revive the keyboard anyway |

The kernel test `init_drains_a_byte_left_in_the_controller` checks the drain instead, with the
controller's command 0xD2 (write a byte into its output buffer as if typed).
