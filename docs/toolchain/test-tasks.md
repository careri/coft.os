# Tasks test: `test_tasks.py`

[`tools/test_tasks.py`](../../tools/test_tasks.py) checks step 11 from outside: two kernel tasks
interleave their output, and the timer keeps ticking ([tasks.md](../kernel/tasks.md)).

```sh
tools/test_tasks.py [path/to/kernel]
```

## How it works

One boot with COM1 on a socket, run to `kernel::boot_done`, then to the prompt. Over COM1:

| # | Typed | Why |
|---|-------|-----|
| 1 | `uptime` | Seconds at the start |
| 2 | `count 20` | Two tasks print `a 1` … `a 20` and `b 1` … `b 20`, 0.3 s apart, without yielding |
| 3 | `ps`, 1 s later | The tasks while they run |
| 4 | `ps`, after `a 20` and `b 20` | The tasks were reaped |
| 5 | `ab`, then Ctrl+T (0x14), then Ctrl+C | The process view at the kernel prompt, after the count lines (so nothing prints in between) |
| 6 | `uptime`, 10 s after the first | The timer kept running |

The task lines arrive between prompts and echoed keys (a line can follow the prompt: `> a 1`), so
they are found by pattern anywhere in the COM1 text, not by position.

## Checks

| Check | Passes when |
|-------|-------------|
| `a` and `b` lines | 1 to 20, each in order |
| Interleaved | The first `b` line comes before the last `a` line (seen: `abab…ab`) |
| `ps` while counting | kmain, count-a, count-b |
| `ps` after | Only kmain |
| Ctrl+T | `ab^T`, the view's header and kmain's row only, then `> ab` again ([view.md](../kernel/view.md)) |
| Ticks keep coming | Over at least 10 s, the uptime grew by the wall-clock time minus 2 s |

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing. Takes about
15 s.
