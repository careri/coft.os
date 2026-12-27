# Boot visualiser

Tools that show how the OS boots: which code runs, in which order, at which address. They live in
[`tools/viz/`](../../tools/viz). How to use them: [visualiser.md](../toolchain/visualiser.md).

| Part | State | Doc |
|------|-------|-----|
| Static facts from the kernel ELF (`elfinfo.py`) | done | [elfinfo.md](elfinfo.md) |
| Start page: memory map, boot phases, call graph (`build_page.py`, `static/`) | done | [start-page.md](start-page.md) |
| Recorded kernel trace (`record.py`, `timeline.py`) | done | [record-and-trace.md](record-and-trace.md) |
| Replay in the viewer (`static/replay.js`) | done | [replay.md](replay.md) |
| gdb RSP client for live control (`rsp.py`) | done | [rsp.md](rsp.md) |
| Live control of QEMU from the browser (`server.py`, `static/live.js`): Start, Run, Pause, Step, Reset, Stop | done | [server.md](server.md) |
| Instruction details: a box under a clicked disassembly row (`static/isa.json`, `static/isa.js`) | done | [isa.md](isa.md), [start-page.md](start-page.md#instruction-details) |
| Step over, Step out, Run to, Animate, halt detection, with their buttons | done | [server.md](server.md), [stackdelta.md](stackdelta.md) |

## What runs before the kernel

Measured with QEMU 10.2.1 (`-cpu 486 -m 32M -kernel -nic none`): about 5.8 million firmware instructions run
before `_start`. The kernel itself is linked at 1 MiB, but so is a relocated copy of SeaBIOS near the
top of RAM, so the tools classify addresses with the kernel's own `__kernel_start`..`__kernel_end`.

| Phase | Where | Instructions |
|-------|-------|--------------|
| Reset vector | 0xFFFFFFF0 (CS base 0xFFFF0000) | 90 |
| SeaBIOS, real mode | 0xF0000–0xFFFFF | ~31 000 |
| SeaBIOS, 32-bit | 0xE0000–0xEFFFF, and a copy near the top of RAM | ~5 500 000 |
| Option ROMs | VGA BIOS at 0xC0000 | ~300 000 (with the loader) |
| Multiboot loader | `multiboot_dma.bin`, a 1 KiB option ROM at 0xCA000 | copies the kernel to 1 MiB, then jumps to `_start` |
| Kernel | `__kernel_start`..`__kernel_end` | ~800 000 in the debug build, 60 % of it the VGA screen clear |

Option ROMs are found by their header: the bytes `55 AA` and a size byte (× 512). SeaBIOS chooses
their addresses at boot, so the tools read the headers instead of assuming addresses.
