# Syscalls: `syscall.rs`

Steps 12 and 13. A user program asks the kernel for something with `int 0x80`
([`kernel/src/syscall.rs`](../../kernel/src/syscall.rs)). Gate 0x80 is a trap gate with DPL 3: ring
3 may use it, and interrupts stay on, so a syscall runs as kernel code of the calling task and can
be preempted or block ([user-mode.md](user-mode.md#entering-the-kernel-from-ring-3)).

| Word | Meaning |
|------|---------|
| errno | An error number, returned negated in EAX (as Linux): −2 is `ENOENT` |
| fd | File descriptor: the small number a process names an open file or the screen with ([process.md](process.md#file-descriptors)) |

## The ABI

| Register | In | Out |
|----------|----|-----|
| EAX | Number | Result: ≥ 0, or −errno |
| EBX, ECX, EDX | Arguments 1–3 | Unchanged |
| ESI, EDI | Arguments 4–5 (only `listdir`, step 15) | Unchanged |

## The calls

| # | Name | Arguments | Result |
|---|------|---------------|--------|
| 0 | `exit` | status | Does not return ([user-mode.md](user-mode.md#running-a-program)). From ring 0: −ENOSYS |
| 1 | `write` | fd, buffer, length | Bytes written to fd 1 or 2 (screen and COM1). −EBADF (another fd), −EFAULT, −EINVAL (length > 4096) |
| 2 | `read` | fd, buffer, length | Up to `length` bytes, at most 256 a call. fd 0: blocks until a key is there ([terminal.md](terminal.md)). A file: from its offset, read from the disk; 0 at its end. −EBADF, −EIO (a disk error), −EFAULT, −EINVAL (length > 4096), −EINTR (Ctrl+C while it waited) |
| 3 | `open` | path, length | fd ≥ 3 for the file at the path (a relative path is taken from `/`; [ext2.md](ext2.md#paths)). −ENOENT (also when a word of the path is not a directory), −EISDIR (a directory), −ENXIO (a symlink or device), −EMFILE (8 fds in use), −ENAMETOOLONG (> 255 bytes), −EIO, −EFAULT, −EINVAL (not UTF-8) |
| 4 | `close` | fd | 0. −EBADF |
| 5 | `listdir` | path, path length, index, buffer, size | Entry `index` of the directory at the path, without `.` and `..`: its name copied to the buffer, its length returned; 0 past the last entry. −ENOENT, −ENOTDIR (not a directory), −ENAMETOOLONG (path > 255 bytes), −EINVAL (buffer too small), −EIO, −EFAULT. Step 15; a later step replaces it with `getdents` |
| 6 | `exec` | command line, length | The pid of a new child running the line's program, with the rest as its arguments ([process.md](process.md#start-spawn)). The program is a path if it holds a `/`, else `/bin/NAME`. −ENOENT, −ENOEXEC (not a valid ELF, or not a regular file), −ENAMETOOLONG, −EIO (reading its first page failed), −EAGAIN (no task slot, or the process table full), −ENOMEM, −EINVAL (empty, over 128 bytes, or not UTF-8), −EFAULT |
| 7 | `wait` | pid, pointer to a status word | Blocks until child `pid` ends: 0 if it exited (the word: its code), 1 if it was killed (the word: the exception number, 0 for Ctrl+C). −ECHILD (not its child, or already collected), −EFAULT, −EINTR (Ctrl+C asked for the caller's own end) |
| 8 | `interrupt_mode` | mode | 0. What Ctrl+C does to the caller: 0 ends it (the default), 1 gives it the byte 0x03 on fd 0 instead (step 14, the shell; [user-mode.md](user-mode.md#ctrlc)). −EINVAL (another value). Ignored for a task that is not a process |
| other | | | −ENOSYS (38) |

| errno | Number |
|-------|--------|
| `ENOENT` | 2 |
| `EINTR` | 4 |
| `EIO` | 5 |
| `ENXIO` | 6 |
| `ENOEXEC` | 8 |
| `EBADF` | 9 |
| `ECHILD` | 10 |
| `EAGAIN` | 11 |
| `ENOMEM` | 12 |
| `EFAULT` | 14 |
| `ENOTDIR` | 20 |
| `EISDIR` | 21 |
| `EINVAL` | 22 |
| `EMFILE` | 24 |
| `ENAMETOOLONG` | 36 |
| `ENOSYS` | 38 |

`exec` starts a child and returns, so the caller goes on (there is no `fork`); `wait` collects it.

## User pointers

**The check** (`user::check_range(start, length, writable)`): the range does not wrap, ends at or
below 0xC0000000, and every page in it has PRESENT | U/S (and R/W when the kernel will write
there) in both its PDE and its PTE (`paging::user_page`). CR0.WP makes the kernel fault on a
read-only page, so `read`, `listdir` and `wait` check writable.

| Rule | Why |
|------|-----|
| The whole range is checked before anything is done | A bad buffer has no effect: `write` prints nothing, `read` takes no key |
| Paths and command lines are copied into a kernel buffer once, then used from there | A change in user memory afterwards cannot affect the kernel |
| Data goes through a 256-byte kernel buffer | One copy loop, the same for every call |
| The pages cannot vanish between the check and the copy | Only the process itself changes its user mappings (one task per process, no `munmap`), and it is ended only in its own task |

## Tests

| Test | Checks |
|------|--------|
| `an_unknown_syscall_is_enosys` | Number 99; `exit` from ring 0 |
| `write_checks_its_arguments` | Too long, a kernel address, length 0, fd 0 and fd 3 |
| `the_other_syscalls_check_their_arguments` | A bad fd, a kernel buffer for `read`, `open`, `listdir`, `exec`, `wait`; a too-long name and line; `listdir`'s path checks (the rest through `ls` in `user.rs`) |
| The programs ([user-mode.md](user-mode.md#the-test-programs)) | Each syscall from ring 3: `cat`, `ls`, `parent`, `readkey`, `badptr` |
