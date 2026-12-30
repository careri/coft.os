# `tools/test_command_line.py`: command line test

[`tools/test_command_line.py`](../../tools/test_command_line.py) types commands into the running
kernel and checks the answers ([command-line.md](../kernel/command-line.md)). COM1 is on a Unix
socket (`run.py --serial-socket`) for typing, and its output is read from the log file; the QEMU
monitor types on the keyboard. It uses the shared [`qemu_session.py`](qemu-session.md).

```sh
cargo build && tools/test_command_line.py
```

## How it works

| Step | Detail |
|------|--------|
| Boot | `QemuSession(monitor_socket=True, serial_socket=True)`. gdb runs to `boot_done` and detaches; the test waits until the log shows the first prompt `\n> ` |
| Type a line | `serial_write("time\r")` (CR, as a terminal sends for Enter), or `sendkey` through the monitor for the keyboard |
| Read the answer | Wait until the log has one more prompt. The new text is the echoed line, the answer lines, and the prompt (which has no line end): the answer is the lines in between, compared whole |
| Why the log, not the socket | A socket client gets only what COM1 writes after it connects; the log file gets everything, with or without a client (QEMU 10.2.1). The session's reader thread drops what comes down the socket at once, so its buffer never fills ([qemu-session.md](qemu-session.md)) |

## Checks

| Check | Typed | Passes when |
|-------|-------|-------------|
| First prompt | — | `\n> ` in the log within 10 s |
| echo | `echo hello world` | `hello world` |
| time | `time` | One `Time (RTC, UTC): ...` line, within 10 s of the host's UTC clock |
| uptime | `uptime` | `uptime N s (M ticks)` |
| help | `help` | One line per command, in table order (`map` and `peek` since step 9, `count` and `ps` since step 11) |
| mem | `mem` | `frames: N free of M (K MiB usable)`, then memory map lines, one available entry starting at 0x00100000, then the `heap: … KiB mapped, …` line |
| disk | `disk` | `disk: ATA primary master, …`, then `mounted at /: tar, read-only, no directories`, then one line per file with its sectors |
| Unknown command | `nope` | `unknown command: nope (try help)` |
| Backspace | `echx`, DEL, `o k` | `k` |
| Arrow key | ESC `[A`, then `echo up` | `up`: the arrow did nothing |
| Ctrl-C | `echo lost`, 0x03 | No answer line, a new prompt |
| Keyboard | `sendkey` e c h o spc k ret | `k` |
| clear | `clear` | No answer line; screen row 0 (monitor `xp`) holds only the prompt, row 1 is blank, row 24 still shows the uptime |
| reboot | `reboot` | `rebooting`, then the monitor's `info status` says shutdown within 5 s. `-no-reboot` turns the reset into a shutdown; the gdb stub's `-no-shutdown` keeps QEMU open, so the status can be read |
| halt (second boot) | `halt` | `halted`, then `info registers` shows HLT=1 and EFLAGS IF = 0 |

On a failed check it prints every answer, the monitor's replies and the first boot's COM1 log.
Exit statuses as in [qemu-session.md](qemu-session.md): 0 pass, 1 fail, 2 something missing.
