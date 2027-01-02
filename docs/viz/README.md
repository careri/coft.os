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
| Facts from the ext2 disk image (`ext2info.py`) | done | [ext2info.md](ext2info.md) |
| File system page: disk map, inodes, lookup walk (`fs_page.py`, `static/fs.*`, `GET /fs`) | done | [fs-page.md](fs-page.md) |
| Tasks panel on the live page: the kernel's process view (`tasks.py`, `static/tasks.js`) | done | [tasks.md](tasks.md) |

## What runs before the kernel

Measured with QEMU 10.2.1 (`-cpu 486 -m 32M -kernel -nic none`): about 5.8 million firmware instructions run
before `_start`. A relocated copy of SeaBIOS runs near the top of RAM, so the tools classify
addresses with the kernel's own ranges: the low boot stub `__boot_start`..`__boot_end` (physical,
1 MiB) and, from step 9, the high part `__kernel_start`..`__kernel_end` (0xC01xxxxx).

| Phase | Where | Instructions |
|-------|-------|--------------|
| Reset vector | 0xFFFFFFF0 (CS base 0xFFFF0000) | 90 |
| SeaBIOS, real mode | 0xF0000–0xFFFFF | ~31 000 |
| SeaBIOS, 32-bit | 0xE0000–0xEFFFF, and a copy near the top of RAM | ~5 500 000 |
| Option ROMs | VGA BIOS at 0xC0000 | ~300 000 (with the loader) |
| Multiboot loader | `multiboot_dma.bin`, a 1 KiB option ROM at 0xCA000 | copies the kernel to 1 MiB, then jumps to `_start` |
| Kernel | `__boot_start`..`__boot_end`, `__kernel_start`..`__kernel_end` | ~2 250 000 in the debug build (step 10): the VGA screen clear ~740 000, `paging::init` ~680 000, `frames::init` ~310 000, `heap::init` ~77 000 |

Option ROMs are found by their header: the bytes `55 AA` and a size byte (× 512). SeaBIOS chooses
their addresses at boot, so the tools read the headers instead of assuming addresses.
