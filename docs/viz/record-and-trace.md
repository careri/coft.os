# Recording a boot (`record.py`, `timeline.py`)

[`tools/viz/record.py`](../../tools/viz/record.py) boots the kernel in QEMU and records what it
runs. [`tools/viz/timeline.py`](../../tools/viz/timeline.py) turns the recording into a call timeline
for the viewer.

```sh
cargo build
tools/viz/record.py              # kernel only: about 3 s
tools/viz/record.py --firmware   # also count the firmware per region: about 2 s more
```

`record.py` runs `timeline.py` and then [`build_page.py`](start-page.md) at the end, so
`target/viz/boot.html` replays the new recording. `timeline.py` can also run alone on an existing
recording.

```mermaid
flowchart LR
    q1["QEMU run 1<br/>one instruction per block,<br/>-dfilter kernel range"] -->|trace.log, 119 MB| tr[timeline.py]
    q2["QEMU run 2 (--firmware)<br/>per block, no filter"] -->|named pipe, counted| fw[firmware.json]
    gdb["gdb at boot_done"] -->|"x/2000hx 0xc00b8000,<br/>ROM headers at 0xc00c0000+"| files["vga.json, firmware.json"]
    fw --> tr
    files --> tr
    tr --> out["target/viz/boot.json"]
```

## `record.py`

| Run | QEMU options (through [`run.py`](../toolchain/run-py.md)) | Ends | Writes to `target/viz/record/` |
|-----|-------------------------------------|------|-------------------|
| Kernel | `--exec-log trace.log --one-insn --dfilter <__boot_start>+<size>,<__kernel_start>+<size>` (both kernel ranges) | gdb breakpoint at `kernel::boot_done`, then reads the VGA screen | `trace.log`, `com1.txt`, `vga.json` (2000 cells), `meta.json` (QEMU version, stop reason, breakpoint address, SHA-256 of the kernel file), `facts.json` (elfinfo's facts about the booted kernel) |
| Firmware (`--firmware`) | `--exec-log <named pipe>`: per translation block, no filter | Same breakpoint, then reads 3 bytes at each 2 KiB step in 0xC0000–0xDFFFF, through the direct map (0xC00C0000–0xC00DFFFF: gdb reads virtual addresses); no header found is an error | `firmware.json`: block counts per 512 bytes of PC, option ROMs (`55 AA`, size), the last firmware PC before the kernel |

| Option | Meaning |
|--------|---------|
| `kernel` | Default `target/i486-os/debug/kernel` |
| `--firmware` | Also make the firmware run |
| `--no-trace` | Only record; do not run `timeline.py` or `build_page.py` |
| `-o DIR` | Put the record, `boot.json` and `boot.html` in `DIR`. Default: the record in `target/viz/record`, the other two in `target/viz` |

Exit status: 0 recorded, 1 the kernel did not reach `boot_done` (the stop reason is printed,
e.g. a triple fault), 2 a missing kernel or tool.

| Choice | Why |
|--------|-----|
| Stop at a breakpoint on `boot_done` | Deterministic, unlike waiting for the log to stop growing; gdb can read the screen at the same moment. `boot_done` runs just before `sti`: with interrupts off no timer interrupt lands in the recording, so it is the same each time |
| Firmware log through a named pipe | About 2.4 M lines (176 MB as a file); only counts are kept, so nothing goes to disk |
| Firmware counted per translation block, not per instruction | Decided in the plan: per instruction it would be 6 M lines and slower. A block is a run of instructions without a jump, so counts are smaller than instruction counts |
| ROM headers read at the end | SeaBIOS chooses where each option ROM goes; the header (`55 AA`, size × 512) says where it is |
| The Multiboot loader is the ROM holding the last firmware PC before the kernel | It is the code that jumps to `_start` |
| `facts.json` in the record | `timeline.py` and `build_page.py` describe the kernel that was booted, also if it is rebuilt or lives outside the repository |

## `timeline.py`

```sh
tools/viz/timeline.py [record dir] [--facts elfinfo.json] [-o target/viz/boot.json]
```

Exit status: 0 written, 1 unknown log format, 2 a missing or damaged record file.

| Stage | How |
|-------|-----|
| Parse | `Trace 0: <host> [<CS base>/<linear PC>/<flags>/<cflags>]`, the format of QEMU 10.2. A `Trace` line in another format, or no `Trace` line at all, is an error (exit 1). A last line without a line end (QEMU killed while writing it) is ignored. A last PC equal to the breakpoint address is dropped: that instruction did not run. QEMU 10.2 does not log it (the last PC is `kmain`'s `call boot_done`), but another version might |
| Call stack | From [elfinfo](elfinfo.md)'s instruction map. After a `call`, the next PC starts a frame that returns to `call address + length`. This follows indirect calls too, since the trace has the real target. After a `ret`, frames are popped down to the one that returns to the new PC. If none does, a warning is recorded. A change of function after a `jmp` or branch, or into the next address, is a tail jump or a fall-through and replaces the top frame. A PC that the last instruction does not lead to is an interrupt or exception entry: after an ordinary instruction, a change of function that is not the next address; after a direct `call` or `jmp`, a PC that is not its target (a branch: neither target nor next address); after a `ret`, a function start that no frame returns to. The last instruction's own effect is applied first (the call's frame, the jmp's function, the ret's pop), then an `interrupt` frame is pushed, which `iret` pops (a `ret` never pops past it). After an indirect `call` or `jmp` the target is unknown, so an interrupt there is not seen. The kernel has no interrupts yet; from OS step 7, QEMU's interrupt log (`-d exec,nochain,int`) can mark entries exactly |
| Collapse loops | Bottom up, in each call: a run of identical items (instructions, calls, loops) becomes one loop with a repeat count. "Identical" compares signatures that cover every PC inside, so a loop is collapsed only if every iteration ran the same instructions. Loop bodies are collapsed again, for inner loops |
| Spans | The collapsed tree, flattened: the PC sequence (first iteration of each loop) and spans over it |
| Firmware | Block counts grouped into regions: BIOS ROM below 4 GiB (reset vector), SeaBIOS real mode and 32-bit, VGA BIOS, Multiboot loader, other option ROM area, low memory, SeaBIOS relocated to the top of RAM, kernel |

### `boot.json`

| Key | Content |
|-----|---------|
| `pcs` | Collapsed instruction sequence (linear addresses) |
| `spans` | `[kind, function, start, end, depth, repeat, instructions]`: kind `call`, `interrupt` (a handler entered by an interrupt or exception) or `loop`; function address (`null` for a loop); `start`..`end` indexes into `pcs` (end exclusive); depth (a loop has the depth of its function); repeat; instructions really executed, loops expanded |
| `instructions` | Total instructions really executed |
| `stop`, `qemu` | Why the recording ended (`breakpoint`), QEMU version |
| `kernel_sha256` | SHA-256 of the booted kernel file, from `meta.json`; `build_page.py` leaves the recording out if the kernel differs |
| `com1` | Serial output |
| `vga` | 2000 cells (character + attribute << 8) of the final screen |
| `firmware` | With `--firmware`: `[{name, start, end, tbs}]` by address |
| `warnings` | At most 20 call-stack warnings; none on the current kernel |

## Results on the current debug kernel

| Fact | Value |
|------|-------|
| Kernel instructions to `boot_done` | 977,714 (step 7) |
| After collapsing loops | 81,391 PCs, 4,549 spans, 808 KB of JSON |
| Largest loops | `vga::Writer::clear`: rows ×25, each `clear_row` cells ×80 (744,000 instructions together) |
| Call depth | Up to 23 (`core::fmt` in the debug build) |
| Run to run | The count can differ by an instruction, and the collapsed length by a few thousand; the greedy collapsing is sensitive to small differences |

| Firmware region (per block) | Blocks |
|----|----|
| BIOS ROM below 4 GiB (reset vector) | 20 |
| SeaBIOS, real mode | 7,186 |
| SeaBIOS, 32-bit | 2,026,960 |
| VGA BIOS (0xC0000, 38.5 KiB) | 96,879 |
| Multiboot loader (0xCA000, 1 KiB) | 110 |
| SeaBIOS, relocated (from 0x1FABE00) | 91,838 |
| Kernel | 200,772 |

Calls down to depth 2 (`timeline.py` prints these; the small `core::fmt` helpers are left out here):

```text
_start  (803,369)
  kernel::kmain  (803,362)
    kernel::serial::init  (263)
    kernel::vga::init  (744,265)
    kernel::console::_print  (13,796)
    kernel::console::_print  (38,888)
    kernel::serial::_print  (5,999)
```

## Tests

| File | Covers |
|------|--------|
| [`tools/viz/test_timeline.py`](../../tools/viz/test_timeline.py) | Log parsing and format errors, a cut last line, the breakpoint PC; interrupt entry and `iret` (one frame for the interrupted function, the handler one level below), interrupts right after a `jmp`, `call` and `ret`, `iret` without a frame; nesting, tail jump, return to an unknown address, indirect call; loop collapsing (simple, different iterations, nested); span depths and ranges; firmware regions |
| [`tools/test_qemu_session.py`](../../tools/test_qemu_session.py) | `parse_examine` on real gdb output |

