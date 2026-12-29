# `tools/test_output.py`: output test

[`tools/test_output.py`](../../tools/test_output.py) boots the kernel and checks that `kmain`'s
lines reach both outputs: COM1 (the terminal) and the VGA screen. QEMU and gdb are handled by the
shared [`qemu_session.py`](qemu-session.md).

```sh
cargo build && tools/test_output.py
```

## How it works

| Output | How the test reads it |
|--------|------------------------|
| COM1 | The session writes COM1 to a temporary file (`-serial file:`) and reads it after gdb is done |
| Screen | gdb stops the kernel at `boot_done` (reached after `kmain` has printed, before `sti`: no timer interrupt changes the screen) and dumps the first 3 rows of VGA memory with `x/240hx 0xc00b8000` (gdb reads virtual addresses: physical 0xB8000 through the direct map, step 9). Only dump lines starting with `0xc00b8…:` are parsed; each `u16` is decoded into character and attribute |

## Checks

| Check | Passes when |
|-------|-------------|
| `boot_done` reached | gdb printed `Breakpoint 1,`; otherwise the stop reason is shown (e.g. a triple fault) and nothing else is compared |
| COM1: greeting | A line `Hello from kmain` |
| COM1: Multiboot info line | A line `Multiboot info at 0x` + 8 hex digits |
| COM1: COM1-only line | A line `(this line goes to COM1 only)` |
| COM1: RTC time line | A line `Time (RTC, UTC): YYYY-MM-DD HH:MM:SS` |
| COM1: RTC time within 10 s of the host (UTC) | That time is within 10 seconds of the host's UTC clock, read right after the run (QEMU's RTC follows the host) |
| Screen: 3 rows read | The dump had all 240 cells |
| Screen row 0: greeting | Row 0 reads `Hello from kmain` |
| Screen row 1: Multiboot info line | Row 1 matches the info line |
| Screen row 2: RTC time line | Row 2 matches the time line |
| Screen: no COM1-only line | `serial_println!` text is not on screen |
| Screen: attribute 0x07 | Every non-blank cell is light grey on black |

The status row (row 24) is not read: it is empty at `boot_done`. [`test_keyboard.py`](test-keyboard.md)
checks it on the running kernel.

On a failed check it prints COM1 and the decoded screen. Exit statuses as in
[qemu-session.md](qemu-session.md): 0 pass, 1 fail, 2 something missing.
