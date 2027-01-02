# `tools/qemu_session.py`: shared QEMU + gdb test session

[`tools/qemu_session.py`](../../tools/qemu_session.py) holds what every test that boots the kernel
needs: start QEMU paused, run a gdb script against it, read COM1, and always stop QEMU.
[`test_boot.py`](test-boot.md), [`test_output.py`](test-output.md),
[`test_keyboard.py`](test-keyboard.md), [`test_command_line.py`](test-command-line.md) and the
visualiser use it.

```python
with QemuSession(kernel) as session:
    result = session.run_gdb(["break kernel::kmain", "continue", "print magic"])
    serial = session.serial_output()
result.require_breakpoint()   # FAIL with the stop reason if the breakpoint was not reached
```

## What it does

| Part | Behaviour |
|------|-----------|
| Start | Refuses if `gdb` or `qemu-system-i386` is missing, or port 1234 is taken. Starts `run.py <kernel> --headless --gdb --serial-file <tmp>/com1.txt` and waits (up to 10 s) for the gdb stub. If QEMU exits first (e.g. `check_elf.py` failed in `run.py`), its stderr is part of the failure message |
| COM1 | Written to a temporary file, not a pipe: a full pipe (64 KiB) would block QEMU. The directory is made in `__enter__`, inside the same `try` that stops QEMU, so a failed start removes it too |
| Extra options | `QemuSession(kernel, run_args)` passes `run_args` on to `run.py`, e.g. `["--exec-log", path, "--one-insn"]` |
| `gdb_socket=True` | The gdb stub on a Unix socket, `session.socket_path`, in the session's temporary directory (mode 700, so only this user can connect), for an RSP client such as the visualiser's [rsp.py](../viz/rsp.md). Needs no `gdb` and no free port 1234; `run_gdb` is refused. Start waits until the socket accepts a connection |
| `monitor_socket=True` | Also the QEMU monitor on a Unix socket, `session.monitor_path`, in the same directory (`run.py --monitor-socket`). Combines with either gdb stub |
| `monitor(command, timeout=10)` | Sends one HMP command (`sendkey h`, `xp /80hx 0xb8f00`) and returns its answer. One connection per session, opened on first use. The monitor echoes each typed character with terminal escapes; the answer is what follows the first `\r\n` up to the next `(qemu) ` prompt (`monitor_answer`). No prompt within the timeout is a `SessionError` |
| `serial_socket=True` | COM1 also on a Unix socket, `session.serial_path` (`run.py --serial-socket`); its output still goes to the log file `serial_output()` reads |
| `serial_write(text)` | Types `text` into COM1 (`\r` for Enter). One connection, opened on first use. Blocking `sendall`, so text of any length goes out whole. A reader thread (started on first use, stopped by `__exit__`) drops what COM1 sends down the socket as soon as it arrives. Without it the buffer fills after a few hundred bytes: the kernel writes one byte at a time and each small write takes far more than a byte of buffer, so even a 50 ms pause lets it fill; QEMU then gets EAGAIN, stalls COM1 and logs a retried byte twice |
| `wait_for_serial(predicate, what, timeout=10)` | Polls `serial_output()` until `predicate(text)` holds and returns the text; else a `SessionError` naming `what`, with the output |
| `handle_sigterm=False` | Leaves SIGTERM alone. Python sets signal handlers only on the main thread; the visualiser's [server.py](../viz/server.md) starts sessions from request threads and handles SIGTERM itself |
| `run_gdb(commands, timeout=30, end="kill")` | `gdb -batch` with `target remote 127.0.0.1:1234`, the commands, then `end`: `kill` stops QEMU; `detach` lets the kernel run on (for the monitor). The timeout is reported as a failure, not a traceback |
| `parse_examine(output, unit)` | Memory values from gdb `x/N<unit>x` dumps as `{address: value}`; `unit` is the size in bytes. Breakpoint and other lines are skipped |
| Stop reason | `GdbResult.stop_reason()`: `breakpoint` if gdb printed `Breakpoint 1,`; `triple fault at <address> (<function>)` if gdb got `SIGQUIT` (how QEMU with `-no-shutdown` reports a triple fault); otherwise the signal or "unknown". `require_breakpoint()` turns anything but `breakpoint` into a failure |
| Stop | On leaving the `with` block, on an exception, and on SIGTERM (turned into `SystemExit` so cleanup runs), `run.py` is terminated, then killed after 5 s. `run.py` is QEMU's parent (step 17): on SIGTERM it stops QEMU and removes its copy of the disk |

## Exit statuses (via `main_wrapper`)

| Status | Exception | Meaning |
|--------|-----------|---------|
| 0 | — | The test passed |
| 1 | `SessionError` | A test failure: printed as one `FAIL  <reason>` line |
| 2 | `SetupError` | Something missing: kernel file, symbol, tool |

## Unit tests

[`tools/test_qemu_session.py`](../../tools/test_qemu_session.py) checks the stop-reason detection
on trimmed copies of real gdb output: a breakpoint hit, a triple fault before the breakpoint (forced
by loading an empty IDT and executing `int3`), and no stop at all; and the monitor's answer cut out
of a real reply (echo with escapes, answer, prompt).
