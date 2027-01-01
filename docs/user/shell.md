# The shell: `sh`

Step 14. [`user/src/bin/sh.rs`](../../user/src/bin/sh.rs) is a user program in ring 3 that reads
a line from the keyboard, runs it, and comes back to its prompt. It uses only syscalls: `read`,
`write`, `open`, `getdents`, `close`, `chdir`, `getcwd`, `exec`, `wait`, and `interrupt_mode`
([syscalls.md](../kernel/syscalls.md)).

```text
> run sh
$ hello
hello from ring 3
[18]
$ exit 3
sh exited (3)
>
```

## Starting and leaving it

The kernel command line (`> `) stays the boot console. `run sh` starts the shell as the foreground
program, so it gets the keys ([terminal.md](../kernel/terminal.md)). `exit` ends it, and the kernel
prints `sh exited (CODE)` and its own prompt again, as for any program `run` started.

## The line

The kernel does not echo, so the shell reads one byte at a time from fd 0 and prints what it keeps.

| Byte | Effect |
|------|--------|
| Printable (0x20–0x7E) | Added and printed. The line holds at most 127 bytes; further ones are dropped |
| Backspace (0x08; 0x7F over COM1 becomes 0x08) | Removes the last byte; prints `\x08 \x08` (back, blank, back) |
| Enter (`\n`) | Ends the line |
| 0x03 (Ctrl+C, below) | Drops the line: `^C`, a new prompt |
| Other control bytes | Ignored |

The line buffer is a `static` (in `.bss`), not on the stack: the user stack is one page, and a debug
build keeps every local of every inlined call in its frame.

Spaces around the line are dropped; an empty line gives a new prompt. The kernel's key ring holds
64 bytes, so text pasted faster than the shell reads it loses what does not fit.

## Running the line

| Line | Effect |
|------|--------|
| `exit [CODE]` | Ends the shell with CODE (default 0). Not a number: `sh: exit: not a number` |
| `help` | `built-ins: cd [DIR], exit [CODE], help, pwd`, then `programs:` and the programs in `/bin` (`open("/bin", O_DIRECTORY)`, `getdents`) |
| `cd [DIR]` | `chdir(DIR)`; no argument: `/` (there is no `HOME` yet). Errors: `sh: cd: DIR: not found` (−ENOENT), `sh: cd: DIR: not a directory` (−ENOTDIR), else `sh: cd: DIR: error -N` |
| `pwd` | `getcwd`: the current directory's path |
| Anything else | `exec(line)`: the first word names the program (a path from the current directory if it holds a `/`, such as `./hello`; else a name looked for in `/bin`), the rest are its arguments. The program gets the shell's current directory. Then `wait(pid)` |

| After the program | Printed |
|-------------------|---------|
| Exited 0 | Nothing |
| Exited with another code | `[CODE]` |
| Killed (an exception or Ctrl+C) | Nothing: the kernel already printed `NAME killed: …` |
| Load failed after `exec` returned | The kernel prints `run: NAME: …`; the shell shows `[-5]` (EIO) or `[-12]` (ENOMEM) |

| `exec` fails | Printed |
|--------------|---------|
| −ENOENT, −ENOTDIR | `sh: NAME: not found` |
| −ENOEXEC | `sh: NAME: not a program` (a text file such as `/hello.txt`, or a directory) |
| Another error | `sh: NAME: error -N` |

The prompt stays `$ `: `pwd` shows where the shell is.

While the program runs the shell is blocked in `wait` and reads nothing, so the program gets the
keys (`readkey` works under the shell). A key typed while a program ends stays in the ring for the
shell's next `read`.

## Ctrl+C

At start the shell calls `interrupt_mode(1)`: Ctrl+C then does not end it when it is the target,
but reaches it as the byte 0x03 on fd 0 ([user-mode.md](../kernel/user-mode.md#ctrlc)).

| Where the shell is | Ctrl+C |
|--------------------|--------|
| At its prompt | The byte 0x03: `^C`, the line dropped, a new prompt |
| In `wait` for a program | The kernel follows the `wait` chain to the program and ends it (and what it started). The program's mode is its own: it starts in mode 0, so it dies |
| Between `exec` and `wait` | It has a running child, so it is not at its prompt: the child and what it started are ended, no byte |

A program started without being waited for (`parent nowait spin`) runs on as an orphan once its
parent ended: Ctrl+C at the prompt gives 0x03 to the shell. There is no `kill` command yet.

Syscall 8 is open to every program. A program in mode 1 that never reads fd 0 (a bug, or a hung
shell) ignores Ctrl+C: the 0x03 only waits in the ring. As the foreground program it also has the
keys, so the kernel command line cannot be reached either: only a reboot ends it. `sh` always reads,
so it does not happen today; a key the kernel always keeps for itself would be the fix.

`sh` run from `sh` works: the inner one is a child, and Ctrl+C at its prompt reaches the inner one
(the end of the `wait` chain).

## Not in it

No pipes, redirection, quoting, variables, history, or a cursor that moves (arrow keys give no byte).

## Tests

| Test | Checks |
|------|--------|
| `interrupt_mode_byte_delivers_ctrl_c` (kernel, `user.rs`) | Drives `sh` with `terminal::push_byte`: Ctrl+C at its prompt leaves it running; `spin` typed, Ctrl+C ends spin, not sh; `exit 5` ends sh with 5 |
| `interrupt_mode_byte_with_a_child_ends_the_child` (kernel, `user.rs`) | `sh` with a child it does not wait for: Ctrl+C ends the child, not sh; no 0x03 in the ring |
| [`test_shell.py`](../toolchain/test-shell.md) | In QEMU over COM1: every behaviour above |
