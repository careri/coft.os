# Live QEMU in the browser (`tools/viz/server.py`)

Serves the start page with a "Live QEMU" section whose buttons drive a real QEMU: Start, Run,
Pause, Step, Reset, Stop. After every stop the page shows the registers, the linear PC and where
it is (a kernel function, or a memory region such as the BIOS), the top of the stack, the VGA
screen and COM1. The disassembly, the call tree and the kernel map follow the PC, as in the replay.

```sh
cargo build
tools/viz/server.py                 # http://127.0.0.1:8765/   (--port N, 0 = any free port)
```

Ctrl+C or SIGTERM stops QEMU and the server. The same page opened from disk (`target/viz/boot.html`)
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
| `GET /` | The page, built like `build_page.py` does (kernel facts, `target/viz/boot.json` if it matches the kernel) with `LIVE = true`. Rebuilt when the kernel file changes |
| `GET /api/state` | The current state (below) |
| `GET /api/events` | Server-Sent Events: the current state at once, then the state after every change; a comment line every 15 s. The browser's `EventSource` reconnects by itself |
| `POST /api/control` | `{"action": "start" \| "run" \| "pause" \| "step" \| "reset" \| "stop"}` → `{"ok": true, "state": …}`; 409 with `{"error"}` if the action does not fit the state; 500 if QEMU or the gdb stub fails |

| State key | Content |
|-----------|---------|
| `status` | `stopped`, `paused`, `running`, or `exited` (QEMU went away) |
| `stop`, `note` | Why it stopped (`SIGTRAP` after Start, a step or a breakpoint; `SIGINT` after Pause); a note such as "the step did not end (hlt?)" |
| `registers` | `eax`..`gs` from the gdb stub |
| `segments`, `cr0`, `halted` | Selector and base of each segment register, CR0 and the HLT flag, from the monitor's `info registers` |
| `pc` | Linear PC = CS base + EIP. At reset this is 0xFFFFFFF0: CS is 0xF000 but its base is 0xFFFF0000, so the base comes from QEMU, not from CS × 16 |
| `stack` | 8 words from SS base + ESP (monitor `xp`, physical) |
| `vga`, `com1` | The 2000 VGA cells (monitor `xp` at 0xB8000, physical, so it keeps working once paging maps the kernel high) and COM1 so far |

## Actions

| Action | Allowed when | Does |
|--------|--------------|------|
| Start | stopped, exited | QEMU paused at the reset vector (`QemuSession(gdb_socket=True)`); connect; read the state |
| Run | paused | `c`; a waiter thread waits for the stop reply and then reads the state |
| Pause | running | the byte `0x03`; the waiter publishes the paused state |
| Step | paused | `s`. If no stop reply comes within 2 s (a `hlt` with interrupts off never ends), the state becomes running and Pause stops it |
| Reset | paused, running | Stop, then Start: `system_reset` would make QEMU exit under `-no-reboot` |
| Stop | always | Close the connection, terminate QEMU |

One action runs at a time (a lock). A waiter from before a Stop or Reset sees a newer generation
number and quits without publishing. If the connection breaks, the state becomes `exited` and
Start works again.

## Safety

The server listens on 127.0.0.1 only, but any web page in the browser can send requests to
127.0.0.1. So:

| Check | Stops |
|-------|-------|
| `Host` must be `127.0.0.1:<port>` or `localhost:<port>` (else 403) | DNS rebinding: a site whose name resolves to 127.0.0.1 sends its own name as Host |
| `POST` must be `Content-Type: application/json` (else 415) | Cross-site forms: a plain form cannot send that type without a CORS preflight, which this server never answers |
| `Origin`, if sent, must be this server (else 403) | Requests from other pages' scripts |
| No CORS headers | Other origins cannot read the answers |
| gdb stub on a Unix socket in a mode-700 directory | Other local users cannot drive QEMU |

## Not yet (step 7)

Step over, Step out, Run to a function, Animate, and polling `HLT` while running.

## Tests

`tools/viz/test_server.py` (18 tests, no QEMU): `info registers` and `xp` parsing; the `Live`
state machine with a fake session and gdb stub (start at the reset vector, refused actions, step,
run + pause, a step that does not end, reset and stop, a lost connection, listeners); the HTTP
checks on a real server on a free port (other Host, form POST, bad JSON, other Origin, 409, SSE).

Checked with QEMU 10.2.1 and the debug kernel: Start gives PC 0xFFFFFFF0; two steps give 0xFE05B
and 0xFE062 (BIOS, real mode); Run then Pause stops in `halt_forever` with HLT=1, the VGA reads
"Hello from kmain"; a step there turns into running, Pause stops it; Reset and Stop leave no QEMU.
