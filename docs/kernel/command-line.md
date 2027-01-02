# The kernel command line: `command_line.rs`, `input.rs`, `power.rs`

From step 7b the booted kernel shows a prompt, `> `, on the screen and on COM1. A line typed on the
keyboard or in the COM1 terminal runs a command. It runs in ring 0, inside the kernel's idle loop,
until the ring 3 shell (step 14) takes over as the user interface.

```text
> time
Time (RTC, UTC): 2026-12-28 12:00:00
> echo hello world
hello world
> help
clear    clear the screen
echo     echo TEXT: print TEXT
...
```

## From a key to a command

```mermaid
flowchart LR
    kbd["keyboard ring"] --> kdec["keyboard::Decoder"]
    com["COM1 ring"] --> sdec["input::SerialDecoder"]
    kdec --> key["Key"]
    sdec --> key
    key --> editor["Editor::feed → Action"]
    editor -->|"Submit(line)"| run["run_line: split, find in COMMANDS"]
    run --> out["answer via println!"]
```

Each round of the idle loop ([interrupts.md](interrupts.md#turning-interrupts-on-the-idle-loop))
takes at most one keyboard scancode and one COM1 byte, decodes them and hands the keys to
`CommandLine::key`. Commands run there, with interrupts on: ticks and keys keep arriving in the
rings while a command prints.

While a program started by `run` is in the foreground (step 13), the idle loop hands the keys to
`terminal::push` instead, and the command line prints no prompt after `run`: it owes one
(`prompt_owed`) and prints it once the program has ended (`prompt_due`). See
[terminal.md](terminal.md).

Ctrl+T never reaches the editor: the idle loop takes it first and calls
`CommandLine::show_tasks`, which prints `^T`, the process view ([view.md](view.md)), then the prompt
and the line typed so far (`Editor::text`), so typing goes on where it was.

## Keys from COM1

A terminal sends bytes, not key codes. `input::SerialDecoder::feed(byte, tick)` turns them into the
same `Key`s as the keyboard's decoder ([keyboard.md](keyboard.md)), the special bytes first,
because they lie inside the Ctrl + letter range:

| Bytes | Key |
|-------|-----|
| CR (0x0D), LF (0x0A) | `Enter`; an LF right after a CR is dropped, so CR LF is one Enter |
| DEL (0x7F), BS (0x08) | `Backspace` (terminals send either) |
| TAB (0x09) | `Tab` |
| 0x01–0x1A | `Control(letter)`: 0x03 is Ctrl-C, 0x14 Ctrl+T |
| 0x20–0x7E | `Char` |
| ESC `[` A, B, C, D | `Up`, `Down`, `Right`, `Left` |
| ESC `[` digits `~` and other sequences | skipped |
| ESC, then 2 ticks (20 ms) of nothing | `Escape` |
| others (0x00, 0x1C–0x1F, 0x80–0xFF) | nothing |

**Why ESC waits.** An arrow key arrives as three bytes. QEMU often delivers them at once, but on a
real UART at 115200 baud they come 87 µs apart, and the idle loop is faster than that: it sees the
ESC alone. So the decoder remembers the tick of the ESC, and `poll(tick)`, called every round, gives
`Escape` only once 2 ticks passed with no next byte. The timer wakes the idle loop every tick, so
this needs no timer of its own. A different byte right after an ESC gives `Escape`, and the key of
that byte at the next `poll`.

## The editor

`Editor::feed(Key) -> Action` holds one line of at most 78 bytes, so the prompt and the line fit one
screen row (Backspace on screen never goes up a row).

| Key | Action | Shown |
|-----|--------|-------|
| `Char`, line not full | `Echo(byte)` | the character |
| `Char`, line full | `Nothing` | |
| `Backspace`, line not empty | `Erase` | `console::erase()` |
| `Enter` | `Submit(line)`; the editor is empty again | new line, the command's answer, a new prompt |
| Ctrl-C | `Cancel` | `^C`, a new prompt |
| `Tab`, `Escape`, arrows, other Ctrl keys | `Nothing` | |
| Ctrl+T (taken before the editor) | | `^T`, the process view, the prompt and the line again |

No cursor movement inside the line, no history: those belong to the shell of step 14.

Ctrl-C works from the keyboard and over [`--serial-socket`](../toolchain/run-py.md). In a terminal
on `-serial stdio`, QEMU itself takes Ctrl-C and ends.

## The commands

`run_line(line, out)` skips leading spaces and splits at the first space after the name: the
arguments are the rest, exactly as typed (`echo  a` prints ` a`). An empty line does nothing. The
answer goes to `out: &mut dyn fmt::Write`: `console::Console` on the real command line, a text
buffer in the tests.

| Command | Answer | Notes |
|---------|--------|-------|
| `clear` | nothing | Blanks the text rows; the status row stays ([vga.md](vga.md)). COM1 is left alone, so terminal and test logs keep their history |
| `count [N]` | nothing; then `a 1` … `a N` and `b 1` … `b N` from two tasks, interleaved | Two tasks switched by the timer ([tasks.md](tasks.md)); N = 5 by default, 1 to 1000 |
| `echo TEXT` | `TEXT` | |
| `halt` | `halted` | `power::halt()`: `cli`, then `hlt` for good. The visualiser shows "halted in kernel::halt_forever" |
| `help` | `name     help text`, one line per command | From the table, so new commands appear by themselves |
| `map ADDR` | `0xc00b8000 -> 0x000b8000 rw`, or `0x00100000 not mapped` | `paging::translate` ([paging.md](paging.md)); `0x` hex or decimal |
| `disk` | `disk: ATA primary master, 5632 sectors (2816 KiB); ext2: 1024-byte blocks, 352 inodes (327 free), 2816 blocks (781 free)`, `mounted at /: ext2, read-write`, then a header and one line per directory and file: `     12       dir  /bin/`, `     13    166988  /bin/hello` (inode, size, path) | `ext2::report` ([ext2.md](ext2.md#use)). Without a disk only the `disk: none …` line |
| `mem` | `frames: 7739 free of 7769 (30 MiB usable)`, then one line per memory map entry: `0x00100000-0x01fdffff available`, then `heap: 64 KiB mapped, 0 bytes used, 1 free blocks, largest 65536 bytes` | `frames::report` ([frames.md](frames.md)), `heap::report` ([heap.md](heap.md)) |
| `peek ADDR` | `0xc00b8000: 0x0720073e` (the cells "> " after `clear`) | Reads 4 bytes at any address, also one that is not a multiple of 4. An unmapped address panics with the page-fault message, on purpose |
| `ps` | ` pid ppid state      ticks  name  cwd  files waits`, then one line per task: `   0    - running     1086  kmain  -  -  -` (wider columns) | `view::report` ([view.md](view.md)); Ctrl+T prints the same at any time |
| `reboot` | `rebooting` | `power::reboot()`, below. Under `run.py` QEMU exits (`-no-reboot`) |
| `run [NAME ARGS]` | without NAME: one line per program, `hello           9408 bytes`; with NAME: nothing, then the program's output and `hello exited (18)` or `NAME killed: …` | Starts a user program in ring 3 in its own task ([user-mode.md](user-mode.md)) as the foreground program: it gets the keys, and the prompt comes back when it ends ([terminal.md](terminal.md)). `run: NAME: no such program`, `no user programs (boot with run.py)`, `out of memory for a page directory`. Several programs can run at once (step 13) |
| `time` | `Time (RTC, UTC): 2026-12-28 12:00:00` | The boot line's format ([rtc.md](rtc.md)); `Time: RTC not ready` if the clock does not answer |
| `uptime` | `uptime 123 s (12345 ticks)` | [pit.md](pit.md) |
| anything else | `unknown command: NAME (try help)` | |

### Adding a command

One row in `COMMANDS`, in name order (a test checks the order), and a function:

```rust
Command { name: "uptime", help: "seconds and timer ticks since boot", run: uptime },

fn uptime(_: &str, out: &mut dyn Write) -> fmt::Result {
    writeln!(out, "uptime ...")
}
```

Added so far: `mem` (step 8, its heap line step 10), `map` and `peek` (step 9), `ps` and `count` (step 11), `run` (step 12), `disk` (after step 14).

## Reboot and halt: `power.rs`

| Step of `reboot()` | Why |
|--------------------|-----|
| Wait (bounded) until 8042 status bit 1 is clear | The keyboard controller takes a command only when its input buffer is empty |
| Command 0xFE to port 0x64 | Pulses the controller's output line 0, wired to the CPU's reset: the classic PC reset |
| Wait 100 ms (10 ticks, interrupts on) | Give the reset time |
| `cli`, `lidt` with limit 0, `int3` | The fallback: `int3` cannot be delivered, nor the #GP, nor the double fault, so the CPU shuts down (a triple fault), and the board resets it |

`halt()` turns interrupts off and halts: only a reset or power-off ends it.

## Tests

| Test | Checks |
|------|--------|
| `input::characters_and_line_ends`, `control_bytes`, `arrows_and_other_sequences` | The byte table above |
| `input::escape_waits_for_the_next_byte` | ESC then `[A` a tick later → `Up`; ESC alone for 3 ticks → `Escape` |
| `command_line::the_editor_echoes_erases_and_submits`, `ctrl_c_drops_the_line`, `a_full_line_takes_no_more` | The editor table |
| `command_line::lines_split_into_name_and_arguments` | Splitting, empty and blank lines |
| `command_line::the_table_is_sorted_and_found` | Names in order, each found, an unknown one not |
| `command_line::commands_answer` | `echo`, `time`, `uptime`, `help`, `mem` (with its heap line), an unknown command, into a text buffer |
| [`test_command_line.py`](../toolchain/test-command-line.md) | `disk`: the disk line with ext2, the mount line, `/` as inode 2, `/bin/hello`, `/lost+found/` |
| [`test_command_line.py`](../toolchain/test-command-line.md) | In QEMU: commands over COM1 (`mem` included) and the keyboard, `reboot`, `halt` |
