# Terminal: keys for user programs

Step 13. [`kernel/src/terminal.rs`](../../kernel/src/terminal.rs) gives user programs the keyboard
as fd 0: `read(0, …)` waits for a key without using the CPU.

## Who gets a key

kmain's idle loop decodes every key, from the PS/2 keyboard and from COM1
([command-line.md](command-line.md#from-a-key-to-a-command)), then:

```mermaid
flowchart TD
    key["decoded Key"] --> ctrlt{"Ctrl+T?"}
    ctrlt -->|yes| view["view::report: ^T and the process view<br/>(at the kernel prompt: the prompt and line again)"]
    ctrlt -->|no| fg{"a foreground program?"}
    fg -->|no| cl["CommandLine::key"]
    fg -->|yes| ctrlc{"Ctrl+C?"}
    ctrlc -->|yes| kill["process::interrupt: the end of the program<br/>(or the child it waits for) is asked"]
    ctrlc -->|no| push["terminal::push: byte into the ring,<br/>wake_all(readers)"]
    push --> reader["a task blocked in read: Ready"]
```

| Part | What |
|------|------|
| Foreground program | The program the `run` command started (`user::run_foreground`): its task id in `FOREGROUND`. Set with interrupts off together with the spawn, so the program cannot end before it is the foreground one |
| Its end | `user::finish` calls `terminal::ended(id)`: if it was the foreground program, there is none any more and the bytes it did not read are dropped |
| The prompt | `run` prints none while the program runs; the command line owes one and prints it once the program has ended ([command-line.md](command-line.md#from-a-key-to-a-command)) |
| Other programs | Programs started another way (the kernel tests) read the same ring; keys reach it only while some program is in the foreground |

## Bytes

| Key | Byte |
|-----|------|
| A printable character | Itself (Shift and Caps Lock applied) |
| Enter | `\n` |
| Backspace | 0x08 |
| Tab | `\t` |
| Escape | 0x1B |
| Ctrl+letter | 1–26, except Ctrl+C and Ctrl+T |
| Ctrl+C | No byte: it ends the foreground program, or the child it waits for; a target in mode Byte (the shell at its prompt) gets 0x03 instead, through `push_byte` ([user-mode.md](user-mode.md#ctrlc)) |
| Ctrl+T | No byte, whoever has the keys: kmain prints `^T` and the process view ([view.md](view.md)) |
| Arrows | Nothing |

The ring holds 64 bytes; a key that finds it full is dropped. `push(key)` adds the key's byte with
`push_byte(byte)`, which also wakes the readers; Ctrl+C for a mode Byte process uses `push_byte(0x03)`. Nothing is echoed: a program prints
what it wants (step 14's shell does its own line editing).

## `read`

`terminal::read(buffer)`: for an empty buffer 0 at once; otherwise
`tasks::wait_until(&READERS, …)` ([tasks.md](tasks.md#blocking-step-13)) with a check that takes
up to `buffer.len()` bytes from the ring and is true once it took at least one. Taking inside the
check, with interrupts off, means two readers never both get one byte, and a key that comes between
the check and the block still wakes the reader. If Ctrl+C asks for the reader's end meanwhile,
`read` returns `None` (the syscall: −EINTR), and the program ends on its way back to ring 3. The
`read` syscall checks the user buffer
(writable) before it blocks, reads into a 256-byte kernel buffer, then copies out
([syscalls.md](syscalls.md)).

## Tests

| Test | Checks |
|------|--------|
| `keys_become_bytes` | Characters, Enter, Backspace, Ctrl+C, an arrow |
| `the_ring_keeps_order_and_drops_when_full` | 67 bytes in: the first 64 come out in order; an empty buffer takes nothing; wrap-around |
| `ending_the_foreground_program_drops_its_keys` | Another task's end changes nothing; the foreground program's end clears it and the ring |
| `a_blocked_reader_uses_no_cpu` (`user.rs`) | `readkey` blocks; its tick count does not move in 20 ticks; after a pushed `x` it exits with 120 |
| [`test_user.py`](../toolchain/test-user.md) | In QEMU: `run readkey`, then `x` over COM1: `readkey exited (120)`, then the prompt |
