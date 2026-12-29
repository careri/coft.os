# Paging test: `test_paging.py`

[`tools/test_paging.py`](../../tools/test_paging.py) checks step 9 from outside: the kernel runs in
the higher half, an unmapped access gives a logged page fault, and a stack overflow into the guard
page gives a logged double fault ([paging.md](../kernel/paging.md)).

```sh
tools/test_paging.py [path/to/kernel]
```

## How it works

| Boot | Steps |
|------|-------|
| 1 (gdb) | Break at `kernel::boot_done`; `info address kernel::kmain`; set ESP to `boot_stack_bottom`; detach. `boot_done` starts with a `call`, whose push lands on the guard page: #PF, whose frame cannot be pushed either, so #DF on its own task. COM1 gets the panic |
| 2 (COM1 socket) | Run to the prompt; type `map 0x100000`, `map 0xc00b8000`, then `peek 0x100000`, which panics with the #PF message |

## Checks

| Check | Passes when |
|-------|-------------|
| `_start` at physical 1 MiB | nm: 0x100000 ≤ `_start` < 0x101000 |
| `_start_high`, `kmain` high | ≥ 0xC0100000 |
| Guard page | `__guard_page` + 4 KiB = `boot_stack_bottom` |
| Stack overflow: logged #DF | COM1: `KERNEL PANIC: ... CPU exception #DF double fault (8) at EIP ..., ESP ...` |
| ESP of the #DF | Above the guard page, at most `boot_stack_bottom` |
| `map` | `0x00100000 not mapped`; `0xc00b8000 -> 0x000b8000 rw` |
| Logged #PF | COM1: `CPU exception #PF page fault (14), error code 0x0, address 0x00100000 (read, not present, kernel)` |

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
