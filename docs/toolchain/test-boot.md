# `tools/test_boot.py`: boot test

[`tools/test_boot.py`](../../tools/test_boot.py) boots the kernel in QEMU and uses gdb to check
that the Multiboot hand-over worked. QEMU and gdb are handled by the shared
[`qemu_session.py`](qemu-session.md).

```sh
cargo build && tools/test_boot.py
```

## How it works

```mermaid
sequenceDiagram
    participant T as test_boot.py
    participant Q as QEMU (paused, gdb stub)
    participant G as gdb -batch
    T->>Q: QemuSession: start, wait for 127.0.0.1:1234
    T->>G: break kernel::kmain, continue
    Q->>Q: boot via Multiboot, _start, call kmain
    G->>Q: read magic, multiboot_info, ESP, the loader's selectors and GDTR at the breakpoint
    G->>Q: break kernel::halt_forever, continue
    G->>Q: read the segment registers and GDTR (monitor info registers)
    T->>Q: stop QEMU (always)
    T->>T: breakpoint reached? then compare values
```

## Checks

| Check | Passes when | Failure means |
|-------|-------------|---------------|
| `kmain` reached | gdb printed `Breakpoint 1,` | Shown with the stop reason, e.g. `triple fault at 0x00101004 (_start ())` |
| magic == 0x2BADB002 | `magic` argument has the Multiboot 1 value | Arguments are passed wrongly (push order, stack alignment) |
| multiboot_info points into RAM | 0 < address < 32 MiB | `EBX` was clobbered before the push |
| ESP inside the boot stack | `boot_stack_bottom <= ESP < boot_stack_top` | `_start` did not set up the stack |
| GDTR = `kernel::gdt::GDT`, limit 55 | At `halt_forever`, the `GDT=` line of `monitor info registers` holds the static's address (from `nm`; the Rust symbol is mangled) | `gdt::init` did not run, or loaded something else ([gdt.md](../kernel/gdt.md)) |
| CS = 0x08, DS/ES/FS/GS/SS = 0x10 | At `halt_forever` | A segment register was not reloaded. QEMU's loader uses the same numbers, so this check alone cannot show the switch; the GDTR check does |

Exit statuses as in [qemu-session.md](qemu-session.md): 0 pass, 1 fail, 2 something missing (also
the `boot_stack_*` or `kernel::gdt::GDT` symbols, or `nm`). It also prints the loader's GDTR and
selectors next to ours.

It needs a debug build: the argument names come from debug info, which is why the dev profile has
`debug = "full"` (see [workspace.md](workspace.md)).
