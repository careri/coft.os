# Processes: `process.rs`

Step 13. [`kernel/src/process.rs`](../../kernel/src/process.rs) turns a user program into a
process: a kernel task with its own page directory ([user-mode.md](user-mode.md)), plus open files,
a parent, and a status that outlives it until the parent collects it.

| Word | Meaning |
|------|---------|
| process | A running user program: its task, its page directory, its entry in the process table |
| pid | Process id: the same number as its task id |
| parent, child | A process that starts another with `exec` is its parent. A program started by the `run` command has no parent |
| fd (file descriptor) | A small number a process uses to name something it reads or writes; an index into its own fd table |
| zombie | A process that has ended but whose parent has not collected its status with `wait` yet: only its table entry is left |
| orphan | A running process whose parent has ended: it has no parent any more |
| command line | The program name and its arguments, as one text: `cat hello.txt` |

## The table

One entry per process, at most 64 (`MAX_TASKS`), in a spin lock taken with interrupts off.

| Field | What |
|-------|------|
| `pid` | The task id |
| `parent` | The parent's pid, or none |
| `zombie` | Its status once it has ended, while its parent may still collect it |
| `file` | The program's inode, a copy ([ext2.md](ext2.md)) |
| `fds` | The fd table: 8 entries (below) |
| `waits_for` | The child it is blocked in `wait` for: Ctrl+C follows it, then also ends the target's running descendants (`parent` links) ([user-mode.md](user-mode.md#ctrlc)) |
| `line` | The command line, up to 128 bytes, kept until the child has copied it to its stack |
| `in_user` | Set by `loaded` right before the program enters ring 3 |
| `on_interrupt` | `Mode::Kill` (the default) or `Mode::Byte`: what Ctrl+C does when this process is the target. Set by syscall 8 through `set_mode` (step 14) |

## File descriptors

A process never names a file or the screen directly in `read` and `write`: it names an fd, a
small number that indexes its own fd table. Each entry is an `Open`:

| `Open` | What | fd |
|--------|------|----|
| `Keyboard` | The keys ([terminal.md](terminal.md)): `read` blocks until one comes | 0 (standard input) |
| `Screen` | The screen and COM1: `write` prints there | 1 (standard output), 2 (standard error) |
| `File { file, offset }` | A file on the disk (its inode, [ext2.md](ext2.md)) and how far it has been read; read-only | 3–7, from `open` |

```mermaid
flowchart LR
    subgraph cat["process cat (pid 5)"]
        f0["fd 0"] --> kb["Keyboard"]
        f1["fd 1"] --> sc["Screen"]
        f2["fd 2"] --> sc
        f3["fd 3"] --> file["File hello.txt, offset 64"]
    end
```

| Rule | Why |
|------|-----|
| Every process starts with 0, 1 and 2; nothing else is inherited | The same start for all; no file is shared between processes |
| `open` gives the lowest free fd; 8 in use: `-EMFILE` | As Unix |
| `read` on a file copies from its offset and moves it on; 0 at the end | Reads go through the file in order |
| Two `open`s of one file: two fds, two offsets | Each has its own place in the file |
| The numbers are per process | fd 3 in one process and fd 3 in another are unrelated |
| `close` frees the fd; the end of the process frees all | Nothing to leak |

## Start: `spawn`

`process::spawn(line, parent, entry)` is behind both the `run` command (no parent) and the `exec`
syscall (the caller is the parent):

| Step | Detail |
|------|--------|
| Checks | The line is 1–128 bytes; its first word names a regular file on the disk (`find_program`: a path if it holds a `/`, else `/bin/NAME`; a directory or symlink is `NotAFile`, −ENOEXEC); its first page (read into a frame that is freed again, `headers`) holds valid ELF headers (`elf::parse_headers`). A bad file or a disk error fails here, at once, with no task made |
| With interrupts off | A free table entry (`TableFull` if none), a new page directory, `tasks::spawn_in` (the task is named after the path's last word, `/bin/hello` → `hello`), then the entry filled in. The child cannot run before its entry is complete |
| fds | 0 Keyboard, 1 and 2 Screen |
| In the child | `user_entry` gets the file and the line from its entry (`start_info`), loads the ELF from the disk (a disk error: exit status −EIO), copies the line to its stack and enters ring 3 ([user-mode.md](user-mode.md)) |

## End: `exited`

`user::finish` calls `process::exited(status)` with interrupts off, just before `tasks::exit`:

| The process | Becomes |
|-------------|---------|
| Has a living parent | A zombie: the status kept, its fds dropped; the task still ends and is reaped |
| Has no parent, or the parent is a zombie | Gone at once |
| Its own zombie children | Gone: nobody can collect them now |
| Its running children | Orphans: their entries go when they end |

Then every task blocked in `wait` is woken. `NAME exited (CODE)` is printed only for a process
without a parent; a parent learns the status from `wait`.

## Waiting: `wait`

`process::wait(pid)` returns `-ECHILD` (`NotAChild`) unless `pid` is a child of the caller. Then it
blocks in `tasks::wait_until` ([tasks.md](tasks.md#blocking-step-13)) on one queue for all exits;
woken by any exit, it checks its own child. Once the child is a zombie it takes the status and
removes the entry, so a second `wait` on the same pid is `-ECHILD`. While it waits, its `waits_for`
names the child. If Ctrl+C asks for the waiter's own end, `wait` returns `Interrupted` (−EINTR).

| Status | Meaning |
|--------|---------|
| `Exited(code)` | `exit(code)`, or `main` returned it. A child that could not load (out of memory) exits with −12 (`-ENOMEM`) |
| `Killed(exception)` | Killed by a CPU exception (13 for #GP, 14 for #PF), or 0 for Ctrl+C |

```mermaid
sequenceDiagram
    participant P as parent
    participant T as process table
    participant C as child
    P->>T: exec("hello"): spawn, child entry
    P->>T: wait(child): not ended, block
    C->>C: runs, exit(18)
    C->>T: exited: zombie (status 18), wake the waiters
    T->>P: woken: the child is a zombie
    P->>T: take status 18, remove the entry
```

## Limits

| Limit | Effect |
|-------|--------|
| 64 entries; zombies keep theirs (not their task slot) | A parent that starts children and never waits fills the table: `exec` then gives `-EAGAIN` |
| One task per process | No threads; only the process itself changes its user mappings |

## Tests

| Test | Checks |
|------|--------|
| `the_program_name_is_the_first_word` | `cat hello.txt` → `cat`; spaces around it |
| `spawn_refuses_bad_lines_and_files` | Empty, over 128 bytes, no such file, not an ELF (`/hello.txt`), `hello.txt` (not in `/bin`: not found), `/bin` (not a file): each its error, nothing added; `hello` and `/bin/hello` are one file |
| `task_0_is_not_a_process` | No fds, `open`, `close`, `wait` refused for task 0 |
| `files_open_read_close` (`user.rs`) | `cat hello.txt` exits 0 (the argument reaches `main`); `cat nosuch` exits 1 |
| `listdir_lists_the_disk` (`user.rs`) | `ls` exits with the entry count of `/`, `ls /bin` with the program count, `ls /hello.txt` with −ENOTDIR |
| `exec_and_wait` (`user.rs`) | `parent` exits 118, `parent kmem` 214 (killed by #PF), `parent nosuch` −2; the table is empty after and every frame is back |
| `ctrl_c_kills_a_spinning_or_blocked_program` (`user.rs`) | Once `spin` is in ring 3 (`in_user`, set by `loaded` before `enter_user`), it ends within a few ticks of `interrupt`, status killed 0; a blocked `readkey` too |
| `ctrl_c_follows_wait` (`user.rs`) | `parent spin`: `interrupt(parent)` asks spin; parent exits 200 |
| `ctrl_c_ends_what_the_program_started` (`user.rs`) | A parent not in `wait`, its child and grandchild: `interrupt(parent)` ends all three |
| `interrupt_mode_byte_delivers_ctrl_c` (`user.rs`) | `sh` (mode Byte) at its prompt: `interrupt` returns sh and it goes on; with `spin` typed, `interrupt` returns spin (found through `waits_for`) and ends it; `exit 5` ends sh with 5 |
| `interrupt_mode_byte_with_a_child_ends_the_child` (`user.rs`) | `sh` with a child it does not wait for: `interrupt(sh)` ends the child, not sh, and pushes no byte |
| `a_parent_exit_frees_its_zombies` (`user.rs`) | `parent nowait hello`: the parent ends first; the table is empty once hello has ended too |
