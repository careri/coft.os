# Processes: `process.rs`

Step 13. [`kernel/src/process.rs`](../../kernel/src/process.rs) turns a user program into a
process: a kernel task with its own page directory ([user-mode.md](user-mode.md)), plus open files,
a current directory (step 16), a parent, and a status that outlives it until the parent collects it.

| Term | Meaning |
|------|---------|
| process | A running user program: its task, its page directory, its entry in the process table |
| pid | Process id: the same number as its task id |
| parent, child | A process that starts another with `exec` is its parent. A program started by the `run` command has no parent |
| fd (file descriptor) | A small number a process uses to name something it reads or writes; an index into its own fd table |
| zombie | A process that has ended but whose parent has not collected its status with `wait` yet: only its table entry is left |
| orphan | A running process whose parent has ended: it has no parent any more |
| command line | The program name and its arguments, as one text: `cat hello.txt` |
| cwd | Current working directory: where a relative path starts |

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
| `cwd` | The current directory: its inode number and its absolute path text (below, step 16) |

`try_visit(visit)` hands each entry to the process view as an `Info` (pid, parent, open files,
`waits_for`, cwd text, zombie or not), with `try_lock` and interrupts off, for Ctrl+T, `ps` and the
visualiser ([view.md](view.md)).

## File descriptors

A process never names a file or the screen directly in `read` and `write`: it names an fd, a
small number that indexes its own fd table. Each entry is an `Open`:

| `Open` | What | fd |
|--------|------|----|
| `Keyboard` | The keys ([terminal.md](terminal.md)): `read` blocks until one comes | 0 (standard input) |
| `Screen` | The screen and COM1: `write` prints there | 1 (standard output), 2 (standard error) |
| `File { inode, offset, flags }` | A file or directory on the disk: its inode number ([ext2.md](ext2.md)), the offset (a byte, for a directory the offset of the next record `getdents` gives) and the `open` flags (access mode, `O_APPEND`) | 3–7, from `open` |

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
| `write` on a file opened for writing writes at its offset (`O_APPEND`: the end) and moves it on (step 17) | As Unix; `read` on `O_WRONLY` and `write` on `O_RDONLY` are −EBADF |
| `lseek` sets the offset (`seek`: `SEEK_SET`, `SEEK_CUR`, `SEEK_END`; below 0 is `Invalid`, over 2 GiB − 1 `Overflow`); `set_offset` stores it | A file can be read anywhere; a directory from a `d_off` |
| Two `open`s of one file: two fds, two offsets | Each has its own place in the file |
| The numbers are per process | fd 3 in one process and fd 3 in another are unrelated |
| `close` frees the fd; the end of the process closes all (`close_files`, from `user::finish` with interrupts on, then `exited` drops the table entry) | Nothing to leak |
| The last `close` of a file `unlink` removed frees it (`ext2::release`), once no fd of any process holds its inode (`open_anywhere`) | As Unix: an open file outlives its name |

`open(path, flags)` ([syscalls.md](syscalls.md#open-flags)), in this order:

| Step | Error |
|------|-------|
| The flags: access mode 3 or an unknown bit | `BadFlags` (−EINVAL) |
| Writing or `O_CREAT` with no disk mounted | `ReadOnly` (−EROFS) |
| `O_CREAT`: a free fd, checked first, so no file is made that no fd would hold | `TooMany` (−EMFILE) |
| `ext2::create` (with `O_CREAT`, `O_EXCL`) or `resolve` | The file system's errors |
| `O_DIRECTORY` on a file | `NotADirectory` |
| Write access to a directory | `IsADirectory` (−EISDIR) |
| A symlink or device | `NotAFile` (−ENXIO) |
| The lowest free fd | `TooMany` |
| `O_TRUNC` with write access: `ext2::truncate` | |

An fd keeps the inode number, not a copy of the inode: from step 17 the disk changes, so `read`,
`write`, `fstat` and `lseek` read the inode again each time. A directory opens read-only, for
`getdents`.

| Call | What |
|------|------|
| `unlink(path)` | `ext2::unlink` from the caller's cwd; an fd of any process holding the file keeps it |
| `mkdir(path)` | `ext2::mkdir` |
| `rmdir(path)` | `ext2::rmdir`; the directory is busy if it is any process's cwd |

## Current directory

Step 16. Each process has a cwd: where a relative path starts.

| Part | What |
|------|------|
| `Cwd { inode, path, length }` | The inode number (read again at each use, not a copy, because step 17 changes directories) and the absolute, normalized text (`getcwd` returns it; ext2 directories do not hold their own names) |
| Start | A child gets its parent's cwd in `spawn`; a program `run` starts (no parent) starts in `/` |
| `resolve(path)` | An absolute path: `ext2::lookup`. A relative one: the cwd's inode number is copied out of the table, the lock is released, then `ext2::lookup_from(cwd, path)`. No disk access under the table lock. Used by `open`, the `stat` syscall, `chdir` and `find_program` |
| `chdir(path)` | `resolve`, which must give a directory (else `NotADirectory`). Then, under the table lock and with no disk access, `path::join` ([path.md](path.md)) of the old text and `path` into a stack buffer, and inode and text set together. The real lookup comes first, so `file/..` fails as POSIX says though the text would join. Over 255 bytes: `NameTooLong`, the cwd unchanged |
| `cwd(text)` | Copies the text out, for `getcwd` |
| Task 0 | Not a process (the kernel tests, the command line): its cwd is always `/`; `chdir` succeeds but keeps nothing |

A process has one thread, so no other `chdir` of the same process runs between the lookup and the
locked step.

## Start: `spawn`

`process::spawn(line, parent, entry)` is behind both the `run` command (no parent) and the `exec`
syscall (the caller is the parent):

| Step | Detail |
|------|--------|
| Checks | The line is 1–128 bytes; its first word names a regular file on the disk (`find_program`: a path from the caller's cwd if it holds a `/`, else `/bin/NAME`; a directory or symlink is `NotAFile`, −ENOEXEC; a component before the last that is a file is `NotADirectory`, −ENOTDIR); its first page (read into a frame that is freed again, `headers`) holds valid ELF headers (`elf::parse_headers`). A bad file or a disk error fails here, at once, with no task made |
| With interrupts off | A free table entry (`TableFull` if none), a new page directory, `tasks::spawn_in` (the task is named after the path's last component, `/bin/hello` → `hello`), then the entry filled in. The child cannot run before its entry is complete |
| fds | 0 Keyboard, 1 and 2 Screen |
| cwd | The parent's; `/` without a parent |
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
| `spawn_refuses_bad_lines_and_files` | Empty, over 128 bytes, no such file, not an ELF (`/hello.txt`), `hello.txt` (not in `/bin`: not found), `/bin` (not a file), `/hello.txt/x` (NotADirectory), `bin/nosuch` (relative: not found): each its error, nothing added; `hello`, `/bin/hello` and `bin/hello` are one file |
| `open_checks_flags_before_the_path` | Access mode 3 and an unknown bit → `BadFlags`; the three ignored flags; `O_WRONLY` on a missing file → `NotFound`; `O_DIRECTORY` on a file and a path through a file → `NotADirectory`; `/bin` with `O_WRONLY` or `O_RDWR` → `IsADirectory`; `O_CREAT` for task 0 (no fd table): `BadFd`, nothing created |
| `seek_moves_within_the_rules` | `SEEK_SET`, `SEEK_CUR`, `SEEK_END`, past the end, below 0, a bad whence, over `i32::MAX` |
| `resolve_takes_task_0_from_root` | Relative paths from `/` for task 0; `ext2::lookup_from` the `/bin` inode (a cwd of `/bin`); a path through a file |
| `task_0_is_not_a_process` | No fds, `open`, `close`, `wait` refused for task 0; its cwd is `/` and stays `/` after `chdir` |
| `files_open_read_close` (`user.rs`) | `cat hello.txt` exits 0 (the argument reaches `main`); `cat nosuch` exits 1 |
| `ls_lists_the_disk_with_getdents` (`user.rs`) | `ls` exits with the entry count of `/` (the cwd of a program `run` starts), `ls /bin` and `ls bin` with the program count, `ls /hello.txt` with −ENOTDIR, `ls /nosuch` with −ENOENT |
| `stat_and_fstest_check_the_step_16_syscalls` (`user.rs`) | `fstest` exits 0; `stat /hello.txt /bin` 0; `stat /nosuch` −ENOENT; `stat /hello.txt/x` −ENOTDIR |
| `wtest_checks_the_step_17_syscalls_and_gives_the_space_back` (`user.rs`) | `wtest` exits 0; the free block and inode counts are as before |
| `the_file_programs_make_copy_and_remove` (`user.rs`) | `mkdir`, `put`, `cp`, `touch`, `cat`, `rm`, `rmdir` on `/u`: exit codes (−EEXIST, −ENOTEMPTY, −ENOENT), the copy's bytes, the free counts as before |
| `exec_and_wait` (`user.rs`) | `parent` exits 118, `parent kmem` 214 (killed by #PF), `parent nosuch` −2; the table is empty after and every frame is back |
| `ctrl_c_kills_a_spinning_or_blocked_program` (`user.rs`) | Once `spin` is in ring 3 (`in_user`, set by `loaded` before `enter_user`), it ends within a few ticks of `interrupt`, status killed 0; a blocked `readkey` too |
| `ctrl_c_follows_wait` (`user.rs`) | `parent spin`: `interrupt(parent)` asks spin; parent exits 200 |
| `ctrl_c_ends_what_the_program_started` (`user.rs`) | A parent not in `wait`, its child and grandchild: `interrupt(parent)` ends all three |
| `interrupt_mode_byte_delivers_ctrl_c` (`user.rs`) | `sh` (mode Byte) at its prompt: `interrupt` returns sh and it goes on; with `spin` typed, `interrupt` returns spin (found through `waits_for`) and ends it; `exit 5` ends sh with 5 |
| `interrupt_mode_byte_with_a_child_ends_the_child` (`user.rs`) | `sh` with a child it does not wait for: `interrupt(sh)` ends the child, not sh, and pushes no byte |
| `a_parent_exit_frees_its_zombies` (`user.rs`) | `parent nowait hello`: the parent ends first; the table is empty once hello has ended too |
