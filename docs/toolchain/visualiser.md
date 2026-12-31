# Using the boot visualiser

The boot visualiser shows how the OS boots: which code runs, in which order, and at which address.
This page explains how to use it. How each part works is in [docs/viz/](../viz/README.md).

## Ways to use it

| Mode | Command | Needs | Shows |
|------|---------|-------|-------|
| Start page | `tools/viz/build_page.py` | A kernel build | Memory map, boot phases, call graph and disassembly, all from the ELF. Opens from disk, with no server |
| Replay | `tools/viz/record.py` | QEMU and gdb | The start page plus one recorded boot that you can step forward and back through: the PCs, the call timeline, and the screen and COM1 at the end |
| Live | `tools/viz/server.py` | QEMU | The page with controls that drive a real QEMU, from the reset vector on |
| File system | `tools/viz/fs_page.py`, or `/fs` on the server | A disk image from `run.py` | How the ext2 disk holds files: a block map, the superblock, inodes, and the lookup of a path ([fs-page.md](../viz/fs-page.md)) |

All three write to `target/viz/` or read from it. Nothing is published.

```mermaid
flowchart LR
    build["cargo build"] --> elf["target/i486-os/debug/kernel"]
    elf --> page["build_page.py"] --> html["target/viz/boot.html<br/>(open from disk)"]
    elf --> rec["record.py<br/>(QEMU + gdb)"] --> json["target/viz/boot.json"]
    json --> page
    elf --> srv["server.py<br/>(QEMU over gdb RSP)"]
    json --> srv
    srv --> browser["http://127.0.0.1:8486/"]
```

## Quick start

```sh
~/.cargo/bin/cargo build        # the debug kernel
tools/viz/record.py             # record a boot; also builds target/viz/boot.html
xdg-open target/viz/boot.html   # replay it

tools/viz/server.py             # live; open the URL it prints
```

| Option | Tool | Effect |
|--------|------|--------|
| `--firmware` | `record.py` | Also counts the ~6 M firmware instructions per region. This takes longer |
| `--no-trace` | `record.py`, `build_page.py` | Record only, or build the start page without a recording |
| `-o` | `record.py`, `build_page.py` | Write somewhere other than `target/viz/` |
| `--port N` | `server.py` | Use another port; the default is 8486 |
| `--disk IMAGE` | `server.py` | The image for `/fs`; the default is `target/user/disk.img` |
| `--token` | `server.py` | Refuse every request that lacks the random token from the printed URL. It is off by default during development, so without it any user on this machine can drive QEMU |

## After changing the kernel

| What changed | Do |
|--------------|----|
| Kernel code | Rebuild, then run `record.py` again. A recording of another kernel build is left out with a warning, so the page shows no replay until you re-record |
| Kernel, with the server running | Rebuild, then Stop and Start on the page, and reload it. The server rebuilds the page when the kernel file or `boot.json` changes, but the QEMU that is already running still has the old kernel |
| Only the page (`tools/viz/static/`) | Run `build_page.py` again. A running `server.py` does not see the change, so restart it |

## Live controls

Press **Start**. QEMU starts paused at the reset vector (0xFFFFFFF0), and about 5.8 million firmware
instructions run before `_start`. To get to the kernel, press **Run to `_start`**.

| Button | Does |
|--------|------|
| Run, Pause | Continue; stop where it is |
| Step | One instruction |
| Step over | One instruction, but runs a whole `call` to its end. On a `rep` row it does one repeat, as Step |
| Step out | Run until the current function returns |
| Run to `_start`, Run to this function | Run until that address. The function button is in the disassembly panel |
| Animate | Step at the slider's rate, from 1 to 50 steps a second, until Pause |
| Reset, Stop | A new QEMU, paused at the reset vector; stop QEMU |

When the CPU halts with interrupts off (`halt_forever`, after a panic), the server notices within
a second and pauses with "halted in kernel::halt_forever". A `hlt` with interrupts on is idling, not
halted: since step 7 a booted kernel sits in its idle loop that way ([interrupts.md](../kernel/interrupts.md#turning-interrupts-on-the-idle-loop)),
so Run keeps running until Pause. A single step never delivers an interrupt (QEMU masks them while
stepping). The full table, including which button works in which
state, is in [server.md](../viz/server.md#the-page).

Ctrl+C stops the server and its QEMU. Only `kill -9` leaves QEMU running.

## Tests

None of the unit tests need QEMU:

```sh
for t in tools/viz/test_*.py; do "$t" || echo "FAILED: $t"; done
```

`test_isa_js.py` runs `isa.js` in node, or in headless Chrome when there is no node. The boot
tests that do use QEMU are in [test-boot.md](test-boot.md) and [test-output.md](test-output.md).

## Where to read more

| Part | Doc |
|------|-----|
| Facts from the ELF | [elfinfo.md](../viz/elfinfo.md) |
| Start page and its files | [start-page.md](../viz/start-page.md) |
| Recording and the call timeline | [record-and-trace.md](../viz/record-and-trace.md) |
| Replay | [replay.md](../viz/replay.md) |
| Live server and its security checks | [server.md](../viz/server.md) |
| gdb Remote Serial Protocol client | [rsp.md](../viz/rsp.md) |
| Stack depth, for Step out | [stackdelta.md](../viz/stackdelta.md) |
| Instruction details box | [isa.md](../viz/isa.md) |
