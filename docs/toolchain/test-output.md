# `tools/test_output.py`: output test

[`tools/test_output.py`](../../tools/test_output.py) boots the kernel and checks that `kmain`'s
lines reach both outputs: COM1 (the terminal) and the VGA screen.

```sh
cargo build && tools/test_output.py
```

## How it works

| Output | How the test reads it |
|--------|------------------------|
| COM1 | QEMU's `-serial mon:stdio` writes COM1 to stdout, which the test captures |
| Screen | gdb stops the kernel at `halt_forever` (reached after `kmain` has printed) and dumps the first 3 rows of VGA memory with `x/240hx 0xb8000`; each `u16` is decoded into character and attribute |

Process handling is the same as in [test-boot.md](test-boot.md): fail early if port 1234 is busy,
and always terminate QEMU.

## Checks

| Check | Passes when |
|-------|-------------|
| COM1: greeting | A line `Hello from kmain` |
| COM1: Multiboot info line | A line `Multiboot info at 0x` + 8 hex digits |
| COM1: COM1-only line | A line `(this line goes to COM1 only)` |
| Screen row 0: greeting | Row 0 reads `Hello from kmain` |
| Screen row 1: Multiboot info line | Row 1 matches the info line |
| Screen: no COM1-only line | `serial_println!` text is not on screen |
| Screen: attribute 0x07 | Every non-blank cell is light grey on black |

| Exit status | Meaning |
|-------------|---------|
| 0 | All checks pass |
| 1 | A check failed (prints COM1 and the decoded screen), the port was busy, or gdb timed out |
| 2 | The kernel or a tool (`gdb`, `qemu-system-i386`) is missing |
