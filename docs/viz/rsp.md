# gdb Remote Serial Protocol client (`tools/viz/rsp.py`)

The live visualiser (`server.py`) drives QEMU through this client alone: run, pause, step,
breakpoints, registers, memory, and QEMU monitor commands. Standard library only; it talks to QEMU's
gdb stub on a Unix socket (`run.py --gdb-socket`).

```sh
mkdir -m 700 /tmp/viz && ./run.py target/i486-os/debug/kernel --headless --gdb-socket /tmp/viz/gdb.sock &
tools/viz/rsp.py /tmp/viz/gdb.sock     # stop reason and registers, here at the reset vector
```

```python
with RspClient.connect_unix("/tmp/viz/gdb.sock") as gdb:
    gdb.registers()["eip"]              # 0xfff0 at reset
    gdb.step()
    gdb.insert_breakpoint(0x1019bd); gdb.cont(); gdb.wait_stop(timeout=30)
    gdb.monitor("info registers")       # text; has CS base and HLT=1
    gdb.read_memory(0xb8000, 160)       # first VGA row
    gdb.cont(); gdb.interrupt(); gdb.wait_stop()
```

## Protocol

| Part | How |
|------|-----|
| Packet | `$<data>#<two hex digits: sum of data bytes mod 256>`; the receiver answers `+` (good) or `-` (resend) |
| Sending | Resent on `-`, at most 3 times |
| Stop reply in place of an ack | QEMU takes a packet that arrives while the VM runs as a pause: it sends the stop reply and drops the packet. The client logs the reply (one warning on the `rsp` logger), drops it and resends |
| Receiving | Bytes before `$` are skipped; a bad checksum is answered with `-`. `}` escapes (byte XOR 0x20) and run-length encoding (`X*n`: n − 29 more copies) are undone |
| Errors | An `Exx` reply raises `RspError`; an empty reply means "not supported". A closed socket or no answer within the timeout (10 s) raises `RspError` / `RspTimeout` |

| Method | Packet | Returns |
|--------|--------|---------|
| `stop_reason()` | `?` | `StopReply` (kind `S`/`T`/`W`/`X`, signal, `T` key/values) |
| `registers()` | `g` | `eax`..`gs`: the first 16 of QEMU's i386 registers (the x87 and SSE ones after them are ignored) |
| `read_memory(address, length)` | `m<addr>,<len>` | bytes, read 1 KiB per packet |
| `step()` | `s` | `StopReply`. If no stop reply comes in time (a step on `hlt` with interrupts off never ends), `RspTimeout`, and the target counts as running: `interrupt()` and `wait_stop()` as after `cont()` |
| `cont()` | `c` | nothing: the target runs |
| `wait_stop(timeout)` | — | the `StopReply` after `cont`. `RspTimeout` leaves it running, so the caller can wait again |
| `interrupt()` | the byte `0x03` | nothing; the stop reply (SIGINT) comes to `wait_stop` |
| `insert_breakpoint` / `remove_breakpoint` | `Z0,<addr>,1` / `z0,<addr>,1` | nothing; a reply other than `OK` raises |
| `monitor(command)` | `qRcmd,<hex command>` | the output, from `O<hex>` packets until `OK`. Refused for commands that change the run state behind the client: `c`, `cont`, `stop`, `system_reset`, `system_powerdown`, `quit`, `q`, `loadvm`, `gdbserver`, `singlestep` |

## Choices

| Choice | Why |
|--------|-----|
| Own client, not gdb/MI or QMP | One protocol changes the run state; no gdb process to parse; Python standard library only (decided in the plan) |
| Unix socket in a mode-700 directory | Other local users cannot connect; the tests' TCP port 1234 stays free. QEMU makes the socket itself mode 755, so the **caller** makes the directory (`mkdir -m 700`); `run.py` does not. Paths are limited to 107 bytes, which `run.py` checks: use a short temporary directory, not a deep checkout's `target/` |
| Thread-safe | The server's threads share one connection: a lock lets one request at a time through, and `interrupt` only writes one byte (under a write lock, so it never lands inside a packet) while `wait_stop` holds the lock |
| Requests refused while running | After `c`, the next packet from the stub is the stop reply; a request then would read it as its answer. Checked before the lock too, so a request from another thread fails at once instead of waiting while `wait_stop` holds the lock |
| Ack mode kept (no `QStartNoAckMode`) | On a local socket the acks cost little, and the fake stub tests the resend path |

## Tests

`tools/viz/test_rsp.py`: 23 tests against a fake stub on a socket pair (no QEMU): checksum, escaping,
run-length, stop replies, registers, a resend after `-`, a bad checksum, an error reply, memory in
chunks, breakpoints, step, continue + interrupt, a timeout that leaves the target running, monitor
output in several packets, a closed connection, a step that never ends, a request while another
thread waits, a stop reply in place of an ack, refused monitor commands. `tools/test_run.py` covers `run.py --gdb-socket`.

Checked against QEMU 10.2.1 and the debug kernel of step 6: at reset `eip=0xfff0 cs=0xf000 eflags=0x2`; one
step gives `eip=0xe05b`; a breakpoint at `_start` stops there; `info registers` through `qRcmd`;
paused in `halt_forever` with `HLT=1`; the first VGA row reads "Hello from kmain".
