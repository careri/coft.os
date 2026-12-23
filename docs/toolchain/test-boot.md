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
    participant Q as QEMU (run.py --headless --gdb)
    participant G as gdb -batch
    T->>Q: start, CPU paused, gdb stub on :1234
    T->>T: wait until port 1234 accepts connections
    T->>G: target remote :1234, break kernel::kmain, continue
    Q->>Q: boot via Multiboot, _start, call kmain
    G->>Q: read magic, multiboot_info, ESP at the breakpoint
    G->>Q: kill
    T->>T: compare with expected values, print ok / FAIL
```

## Checks

| Check | Passes when | Failure means |
|-------|-------------|---------------|
| `kmain` reached | gdb stops at the breakpoint | QEMU did not find or accept the Multiboot header, or `_start` crashed |
| magic == 0x2BADB002 | `magic` argument has the Multiboot 1 value | Arguments are passed wrongly (push order, stack alignment) |
| multiboot_info points into RAM | 0 < address < 32 MiB | `EBX` was clobbered before the push |
| ESP inside the boot stack | `boot_stack_bottom <= ESP < boot_stack_top` | `_start` did not set up the stack |

It needs a debug build: the argument names come from debug info, which is why the dev profile has
`debug = "full"` (see [workspace.md](workspace.md)). It uses gdb port 1234, so stop any other
`run.py --gdb` first.
