# Live QEMU in the browser (`tools/viz/server.py`)

Serves the start page with a "Live QEMU" section whose buttons drive a real QEMU (see
[The page](#the-page) below). After every stop the page shows the registers, the linear PC and where
it is (a kernel function, or a memory region such as the BIOS), the top of the stack, the VGA
screen and COM1. The disassembly, the call tree and the kernel map follow the PC, as in the replay.
While paused, an instruction details box open on the PC row shows the values of the registers the
instruction uses ([start-page.md](start-page.md#instruction-details)). The page is rebuilt when the
kernel or the recording changes, not when `static/` changes: restart the server after editing it.

```sh
cargo build
tools/viz/server.py                 # prints http://127.0.0.1:8486/   (--port N, 0 = any free port)
tools/viz/server.py --token         # prints http://127.0.0.1:8486/?token=…
```

The token is off by default during development: then any local user can drive QEMU. With
`--token`, open the printed URL: it sets a cookie and goes to `/`. The token is new at each start,
so open the new URL after a restart. Ctrl+C or SIGTERM stops QEMU and the server; `kill -9` of the server leaves
QEMU running (stop it by hand). The same page opened from disk (`target/viz/boot.html`)
has no live section.

```mermaid
flowchart LR
    B["Browser<br/>live.js"] -- "POST /api/control" --> S["server.py<br/>Live"]
    S -- "SSE /api/events: state" --> B
    S -- "RSP over a Unix socket<br/>(rsp.py)" --> Q["QEMU, paused at start<br/>(qemu_session.py, run.py --gdb-socket)"]
```

## HTTP API

| Request | Answer |
|---------|--------|
| `GET /?token=…` | Only with `--token`. With the right token: sets the cookie `os-viz-<port>` (HttpOnly, SameSite=Strict) and redirects to `/` (303); a wrong token: 403 |
| `GET /` | The page, built like `build_page.py` does (kernel facts, `target/viz/boot.json` if it matches the kernel) with `LIVE = true`. Rebuilt when the kernel file or the trace file changes; 503 if the kernel cannot be read (cargo still writing it) |
| `GET /fs`, `GET /fs.html` | The file system page ([fs-page.md](fs-page.md)) for the image given with `--disk` (default `target/user/disk.img`). Rebuilt when the image changes; 503 if it cannot be read |
| `GET /api/state` | The current state (below) |
| `GET /api/events` | Server-Sent Events: the current state at once, then the state after every change; a comment line every 15 s. The browser's `EventSource` reconnects by itself |
| `POST /api/control` | `{"action": "start" \| "run" \| "pause" \| "step" \| "step_over" \| "step_out" \| "reset" \| "stop"}`, `{"action": "run_to", "address": N}` (N a number, the linear address), `{"action": "animate", "rate": R}` (R steps per second, 1–50; optional, default 10 or the last rate), or `{"action": "type", "text": S}` (1–256 ASCII characters into COM1: `\r` for Enter, `\x03` for Ctrl+C) → `{"ok": true, "state": …}`; 409 with `{"error"}` if the action does not fit the state; 500 if QEMU or the gdb stub fails |

With `--token`, every request except the token URL needs the cookie (else 403). A refused request closes the
connection, so an unread body is never read as the next request.

| State key | Content |
|-----------|---------|
| `status` | `stopped`, `paused`, `running`, or `exited` (QEMU went away) |
| `stop`, `note` | Why it stopped (`SIGTRAP` after Start, a step or a breakpoint; `SIGINT` after Pause); a note such as "the step did not end (hlt?)" |
| `registers` | `eax`..`gs` from the gdb stub |
| `segments`, `cr0`, `halted` | Selector and base of each segment register, CR0 and the HLT flag, from the monitor's `info registers` |
| `pc` | Linear PC = CS base + EIP. At reset this is 0xFFFFFFF0: CS is 0xF000 but its base is 0xFFFF0000, so the base comes from QEMU, not from CS × 16 |
| `stack` | Eight 32-bit values from SS base + ESP (monitor `x`, virtual: through the current page tables, since ESP is 0xC01xxxxx from step 9) |
| `warning` | Set when Start could not build the instruction map ("no instruction map, Step over steps: …"); the page shows it as a note under the status row |
| `rate` | Animate's steps per second (also kept while paused, for the slider) |
| `kernel_sha256` | SHA-256 of the kernel file at Start. The page compares it with its own kernel and shows "kernel changed since Start: Reset to load it" after a rebuild |
| `vga`, `com1` | The 2000 VGA cells (monitor `xp` at 0xB8000, physical, so it keeps working once paging maps the kernel high) and COM1 so far |
| `tasks`, `tasks_note` | The kernel's process view, read from `TASK_VIEW` with `xp` (tasks.py), or `null` and why not ([tasks.md](tasks.md)) |

## Actions

| Action | Allowed when | Does |
|--------|--------------|------|
| Start | stopped, exited | QEMU paused at the reset vector (`QemuSession(gdb_socket=True, serial_socket=True)`); connect; read the state |
| Run | paused | `c`; a waiter thread waits for the stop reply and then reads the state. Every second while running it also checks for a halted CPU (below) |
| Pause | running, animating | Running: the byte `0x03`; the waiter publishes the paused state. Animating: the thread stops; the state is the last step's |
| Step | paused | `s`. If no stop reply comes within 2 s (a `hlt` with interrupts off never ends), the state becomes running and Pause stops it |
| Step over | paused | On a `call` (from the instruction map: the `elfinfo.py` facts, shared with the page and redone only when the kernel file changes): a temporary breakpoint at the next instruction, then as Run. Anything else, outside the kernel, or no map: Step. A call that never returns (`idle`, `halt_forever`) stays running; Pause stops it. In a recursive function the breakpoint can be hit by a deeper call first |
| Step out | paused | Reads the return address at SS:ESP + *delta*, where *delta* is how far ESP has moved since the function's entry, from its code ([stackdelta.md](stackdelta.md)); it must be right after a `call` in the kernel. Then a temporary breakpoint there, and as Run. In a recursive function a deeper call can reach the breakpoint first: a stop there with ESP at or below the slot steps once (QEMU does not move on `c` with a breakpoint at the PC) and continues, until the frame has returned (ESP above the slot). If the return address is the PC (the row after a recursive call), it steps once first. 409 with the reason outside a kernel function, when *delta* is unknown, or when the value is not a return address (`_start`, called by the bootloader) |
| Run to | paused | A temporary breakpoint at `address`, then as Run. If the PC is already there, it steps until the PC moves (at most 256 steps, for a `rep` row), so it runs to the next time that address runs. A `rep` row still on the PC after that: a temporary breakpoint on the row after it (note "first past the rep row"), then on to `address` (plain note). 409 if it is not a number from 0 to 0xFFFFFFFF, or if it is inside the kernel but not the start of an instruction (that breakpoint would never be hit) |
| Animate | paused, animating | Status `animating`; a thread does Step + read the state `rate` times a second, publishing each step, until Pause, Reset or Stop. While animating, a new `rate` applies at once. It pauses by itself with a note when a step stops for another signal, the CPU is halted with interrupts off, or the next row is a `hlt` with interrupts off (that step would never end, and Pause would wait for it). On a `hlt` row with interrupts on, or with the CPU already halted with interrupts on (after a Pause in an idle `hlt`, the PC is on the row after it), it continues instead (status running): QEMU masks interrupts during a single step, so that step would not end either. Halted with interrupts off pauses it; a step that does not end turns into running, as Step. 409 if `rate` is not a number from 1 to 50 |
| Reset | paused, running, animating | Stop, then Start: `system_reset` would make QEMU exit under `-no-reboot` |
| Stop | always | Close the connection, terminate QEMU |
| Type | paused, running, animating | Writes `text` (1–256 ASCII characters) into COM1's socket (`serial_write`); paused: a note that the kernel reads it once it runs |

Halt check: while `running`, every 1 s the waiter pauses the target (`0x03`), reads `info registers`
and continues unless `HLT=1` with interrupts off (EFLAGS IF = 0); a `hlt` with interrupts on is
idling until the next interrupt, so it continues. Then it stays paused with the note "halted in FUNCTION" (or
"halted at ADDRESS" outside a kernel function); Before step 7, Run from `_start` thus ended paused in
`kernel::halt_forever` without a Pause; now the kernel idles with interrupts on and Run keeps
running until Pause (a panic still ends halted in `halt_forever`). The guest sees only lost time. If Pause comes during a
check, no second `0x03` is sent and the check does not continue; if a temporary breakpoint is
reached at the same moment, or the stop reply is not the check's `SIGINT` (`SIGQUIT` after a triple
fault), it is a normal stop. A step that does not end on a `hlt` is found the
same way.

Speed: QEMU runs a code page that holds a breakpoint one instruction at a time (measured: 45 times
slower). Step over, Step out and Run to are slow when a long loop is on the same 4 KiB page as
their target.

Temporary breakpoints are removed at the next stop (also after Pause) and forgotten on Stop and
Reset, so a later Run never stops at an old target.

One action runs at a time (a lock); the animate thread takes the same lock for each step, so an action waits at most one step. Any failure inside Start closes that QEMU again and sets
`exited`, so a later Start never makes a second QEMU. While running, each halt check (every second)
also reads the registers, stack, screen and COM1 and pushes them with `sampled_at`, so the page
follows a kernel that never stops (since step 7 it idles with interrupts on); the status row shows
`Refreshed` and the time. Otherwise, while the state is not `paused`, the page greys the
registers, stack and screen: they are from the last stop. A waiter from before a Stop or Reset sees a newer generation
number and quits without publishing. If the connection breaks, the state becomes `exited` and
Start works again.

## Safety

The server listens on 127.0.0.1 only, but any web page in the browser can send requests to
127.0.0.1. So:

| Check | Stops |
|-------|-------|
| With `--token` (off by default for now): a random token in the printed URL, then a cookie on every request (else 403) | Other local users: 127.0.0.1 has no user check, so without it anyone on the machine could drive QEMU and read its state |
| `Host` must be `127.0.0.1:<port>` or `localhost:<port>` (else 403) | DNS rebinding: a site whose name resolves to 127.0.0.1 sends its own name as Host |
| `POST` must be `Content-Type: application/json` (else 415) | Cross-site forms: a plain form cannot send that type without a CORS preflight, which this server never answers |
| `Origin`, if sent, must be this server (else 403) | Requests from other pages' scripts |
| No CORS headers | Other origins cannot read the answers |
| gdb stub on a Unix socket in a mode-700 directory | Other local users cannot reach the stub directly |

## The page

`static/live.js` draws the buttons and sends each as a `POST /api/control`; the state comes back
over `/api/events`. The buttons sit in four labelled rows: Session (Start, Reset, Stop), Run (Run,
Pause, Run to `_start`), Step (Step, Step over, Step out) and Animate (button and slider). Buttons
that do not fit the state are disabled and drawn faded (the server checks again).

| Button | Sends | Enabled when |
|--------|-------|--------------|
| Start | `start` | stopped, exited |
| Run, Step, Step over, Step out | `run`, `step`, `step_over`, `step_out` | paused |
| Run to `_start` | `run_to` with the kernel's entry point: skips the firmware | paused |
| Animate + slider (1–50/s) | `animate` with the slider's rate; moving the slider while animating sends the new rate | paused (slider also while animating) |
| Pause | `pause` | running, animating |
| Reset, Stop | `reset`, `stop` | paused, running, animating |
| "Run to this function" (disassembly panel header, live page only) | `run_to` with the shown function's entry | paused |
| COM1 field under the COM1 output: Enter or Send | `type` with the line and `\r` (Enter, as a terminal sends it); the field keeps its focus, so one line follows another | paused, running, animating |
| Ctrl+C (next to the field) | `type` with the byte 0x03: ends the foreground program, or `^C` in the shell | paused, running, animating |
| Ctrl+T (next to Ctrl+C) | `type` with the byte 0x14: the kernel prints the process view on the screen and COM1 ([view.md](../kernel/view.md)) | paused, running, animating |

Under the buttons, a status row of fields: `QEMU` (the state with the stop reason, or "animating at
20/s"), `CPU` ("halted (hlt)" or "executing") and, while running, `Refreshed` (the time of the last
sample). Notes follow, each on its own line starting with "note:": the server's note, the
instruction-map warning, "kernel changed since Start", and, while paused outside the kernel, the
hint to Run to `_start` first (from the reset vector the firmware is millions of instructions,
hours at 50 steps a second). QEMU runs with COM1 on a socket as well (`serial_socket=True`), which `type` writes to. Text typed while paused waits in QEMU until the kernel runs; the note says so. The field takes 255 characters, but a user program reads keys through the kernel's 64-byte key ring ([terminal.md](../kernel/terminal.md)): a longer line sent at once to a running program loses the bytes that do not fit, without a message. The kernel command line reads each key at once and is not affected.

Under the outputs, the Tasks panel: the kernel's process view from the state's `tasks`, one row per
task, the running one in the accent colour and rows that changed since the last state shaded
([tasks.md](tasks.md)).

A refused action (409) shows its reason on the last line, for example
why Step out cannot work here.

## Tests

`tools/viz/test_server.py` (74 tests, no QEMU): `info registers` and `xp` parsing; the process view (no symbol, rows read, a bad magic); the `Live`
state machine with a fake session and gdb stub (start at the reset vector, refused actions, step,
run + pause, a step that does not end, reset and stop, a lost connection, any failure in Start,
the kernel hash, listeners); temporary breakpoints (Step over a call and anything else, no
instruction map and its warning, Run to, Run to the PC, a `rep` row, inside an instruction, a bad
address, a long `rep` row and its note after the row, Pause and Stop remove them); Step out (to the return address, a deeper frame reaching it (stepped off the breakpoint, as the fake stub stops at once on `cont` with a breakpoint at the PC), the return address at the PC, a value not after a call,
an unknown depth, outside the kernel); Animate (steps until Pause, the rate and a rate change, bad rates, other actions refused, one thread after Pause + Animate, Reset and Stop end it, a step that does not end, halt and another signal pause it, a `hlt` row with interrupts off is not stepped, one with interrupts on runs, halted with interrupts on runs); halt detection (continues when not halted or halted with interrupts on, another stop during a check is real, halted in a function and outside one, a step that does not end, Pause during a check, a breakpoint reached during a check); the facts cache; the page cache rebuilding on a new trace; the HTTP checks on a real
server on a free port (token, token URL, a non-ASCII token, no-token mode, other Host, form POST, refused POST closes the
connection, bad JSON, other Origin, 409, 503, SSE, `run_to` with its address, `animate` with its rate).

Checked with QEMU 10.2.1 and the debug kernel of step 6 (it ended in `halt_forever` with
interrupts off; since step 7 a Run is ended by Pause instead): Start gives PC 0xFFFFFFF0; two steps give 0xFE05B
and 0xFE062 (BIOS, real mode); Run then Pause stops in `halt_forever` with HLT=1, the VGA reads
"Hello from kmain"; a step there turns into running, Pause stops it; Reset and Stop leave no QEMU. Run to 0x1019BD
stops at `_start`; Run to `kmain`, three steps, then Step over `call kernel::serial::init` stops at
0x101650, the next row; Run to `kmain` again never gets there, Pause stops in `halt_forever` and a
following Run does not stop at the old breakpoint. Run to 0x101641 (inside `kmain`'s first
instruction): 409. Step out at the entry of `kernel::vga::init` stops at 0x101655 in `kmain`, ESP
4 higher; a stop at the Step out breakpoint with ESP below the slot (forced, on a row in `spec_write_fmt` that the boot runs 4 more times) steps off it each time, then Run ends halted in `halt_forever`; six steps into `vga::init` (inside `SpinLock::lock`), Step out stops at 0x102E91 in
`vga::init`, another at 0x101655; Step out in `_start` is refused (the value at ESP, 0x8151, is not
after a call). Animate from `_start`: 20 steps in 2 s at 10/s, then 100 in 2 s at 50/s after a
rate change; Pause keeps the PC. Run from `_start` pauses by itself after 1.1 s at 0x101633,
HLT=1, "halted in kernel::halt_forever", VGA "Hello from kmain"; a Step there turns into running
and is paused again the same way.

Page (step 7e), headless Chrome on a page copy with `fetch` and `EventSource` stubbed: the buttons
enabled per state as in the table, the slider label follows it, the Animate hint shows only while
paused outside the kernel, each button sends its request (Run to `_start` with the entry point, a
slider change while animating sends the new rate), "Run to this function" is enabled only while
paused. Through the server with a real QEMU: Run to `_start` stops at the entry point; five steps
through `_start` change ESP (the stack set-up); Animate at 20/s for 1 s, then Pause; Run ends
"halted in kernel::halt_forever" with the RTC time on screen row 2.
