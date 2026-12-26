# Replay of a recorded boot (`static/replay.js`)

The "Recorded boot" section of `target/viz/boot.html`. It replays `target/viz/boot.json` (from
[`record.py` and `timeline.py`](record-and-trace.md)), which [`build_page.py`](start-page.md) embeds
as `TRACE`. Without a recording, the section only says how to make one.

```sh
cargo build
tools/viz/record.py --firmware   # records, traces, rebuilds the page
xdg-open target/viz/boot.html
```

## What it shows

| Part | Content |
|------|---------|
| Summary | Kernel instructions to `halt_forever`, the collapsed count, QEMU version; the stop reason and call-stack warnings if there are any |
| Firmware | With `--firmware`: translation blocks per region (reset vector, SeaBIOS, VGA BIOS, Multiboot loader, relocated SeaBIOS, kernel), log-scale bars |
| Call timeline | Canvas flame chart. x: the collapsed instruction sequence; y: call depth. Our functions are coloured, library functions grey, the calls on the current stack highlighted. A call too narrow to draw leaves a 1 px grey mark in its pixel column. A loop is a thin strip at the top of the row below its function, labelled `×N` when there is room. Interrupt handlers are drawn like calls, one level below the interrupted function |
| Position | Index in the collapsed sequence, the real instruction number (loops expanded), PC, function and offset |
| Call stack | The calls and loops around the cursor; click one to zoom to it |
| VGA, COM1 | The screen (80×25, CGA colours) and serial output at the end of the recording |

The rest of the page follows the cursor: the disassembly panel shows the current function with the
current instruction marked, the call tree marks the function, and a line on the kernel image bar
marks the PC.

## Controls

The keys work while the focus is in the replay section (click it, or a control in it); elsewhere
the page keeps Space, Home and the arrows. They are ignored while the speed list has the focus, and Space on a focused button presses that button.

| Control | Key | Does |
|---------|-----|------|
| ⏮ | Home | First instruction |
| ◀ / ▶ | ← / → | Previous / next instruction |
| Play | Space | Steps at the chosen speed (20, 200 or 2000 instructions a second) |
| Next call | Shift+→ | To the next instruction that starts a call |
| Step out | ↑ | To the instruction after the current function returns |
| Zoom out | — | Whole timeline |
| Slider | — | Any position |
| Timeline | — | Ctrl or Shift + wheel: zoom around the pointer (a plain wheel scrolls the page). Drag: pan. Click: move the cursor. Double-click a call: zoom to it. Hover: name and instruction count |

## Choices

| Choice | Why |
|--------|-----|
| The timeline shows the collapsed sequence | 800,000 instructions are 60 % VGA clear; collapsed, the boot is about 23,000 steps and every call stays visible |
| Real instruction number shown next to the collapsed position | Loops are shown once; the number says where in the real run the cursor is. It adds, for each outermost loop before the cursor, the instructions its collapsed copy leaves out |
| Canvas, not SVG | About 1,300 spans redrawn on every step, zoom and pan |
| Disassembly rebuilt only when the function changes | Stepping inside a function only moves the mark |
| The disassembly panel scrolls itself, not with `scrollIntoView` | `scrollIntoView` also scrolls the window; in the one-column layout each step took the timeline off screen |
| Screen and COM1 only at the end | The trace has the instructions, not the values written; a screen per step needs memory reads, which the live mode (steps 5–7) has |
| The kernel phase card shows the recorded count | It was "not measured yet" before |

## Check

There are no browser tests. The page was checked in headless Chrome: Next call, Step out and the
slider move the cursor and update the position, call stack, disassembly mark and kernel-map marker.
The last position shows instruction 803,370 of 803,370.
