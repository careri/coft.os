# `tools/test_boot.py`: boot test

[`tools/test_boot.py`](../../tools/test_boot.py) boots the kernel in QEMU and uses gdb to check
that the Multiboot hand-over worked.

```sh
cargo build && tools/test_boot.py
```

## How it works

```mermaid
sequenceDiagram
    participant T as test_boot.py
    participant Q as QEMU (run.py --headless --gdb, exec'd)
    participant G as gdb -batch
    T->>T: fail early if port 1234 is already taken
    T->>Q: start, CPU paused, gdb stub on 127.0.0.1:1234
    T->>T: wait until port 1234 accepts connections (and QEMU is still alive)
    T->>G: target remote, break kernel::kmain, continue
    Q->>Q: boot via Multiboot, _start, call kmain
    G->>Q: read magic, multiboot_info, ESP at the breakpoint
    G->>Q: kill
    T->>Q: terminate (always, also after a failure or timeout)
    T->>T: compare with expected values, print ok / FAIL
```

`run.py` replaces itself with QEMU, so terminating the process the test started stops QEMU
itself. A failed or timed-out run does not leave a QEMU holding port 1234.

## Checks

| Check | Passes when | Failure means |
|-------|-------------|---------------|
| `kmain` reached | gdb stops at the breakpoint | QEMU did not find or accept the Multiboot header, or `_start` crashed |
| magic == 0x2BADB002 | `magic` argument has the Multiboot 1 value | Arguments are passed wrongly (push order, stack alignment) |
| multiboot_info points into RAM | 0 < address < 32 MiB | `EBX` was clobbered before the push |
| ESP inside the boot stack | `boot_stack_bottom <= ESP < boot_stack_top` | `_start` did not set up the stack |

| Exit status | Meaning |
|-------------|---------|
| 0 | All checks pass |
| 1 | A check failed, port 1234 was busy, QEMU did not start, or gdb took longer than 30 s |
| 2 | The kernel, its boot stack symbols, or a tool (`gdb`, `nm`, `qemu-system-i386`) is missing |

It needs a debug build: the argument names come from debug info, which is why the dev profile has
`debug = "full"` (see [workspace.md](workspace.md)).
