# Syscalls: `syscall.rs`

Steps 12, 13 and 16. A user program asks the kernel for something with `int 0x80`
([`kernel/src/syscall.rs`](../../kernel/src/syscall.rs)). Gate 0x80 is a trap gate with DPL 3: ring
3 may use it, and interrupts stay on, so a syscall runs as kernel code of the calling task and can
be preempted or block ([user-mode.md](user-mode.md#entering-the-kernel-from-ring-3)).

| Term | Meaning |
|------|---------|
| errno | An error number, returned negated in EAX (as Linux): −2 is `ENOENT` |
| fd | File descriptor: the small number a process names an open file or the screen with ([process.md](process.md#file-descriptors)) |
| component | One name of a path, between `/`: `/bin/hello` has the components `bin` and `hello` |
| cwd | Current working directory: where a relative path starts ([process.md](process.md#current-directory)) |

## The ABI

| Register | In | Out |
|----------|----|-----|
| EAX | Number | Result: ≥ 0, or −errno |
| EBX, ECX, EDX | Arguments 1–3 | Unchanged |

No call takes more than three arguments. Strings are passed as pointer and length, without a NUL.
The numbers are our own; the flag, whence, type and errno values are Linux's, so a C library can use
the usual ones.

## The calls

| # | Name | Arguments | Result |
|---|------|---------------|--------|
| 0 | `exit` | status | Does not return ([user-mode.md](user-mode.md#running-a-program)). From ring 0: −ENOSYS |
| 1 | `write` | fd, buffer, length | Bytes written to fd 1 or 2 (screen and COM1). −EBADF (another fd), −EFAULT, −EINVAL (length > 4096) |
| 2 | `read` | fd, buffer, length | Up to `length` bytes, at most 256 a call. fd 0: blocks until a key is there ([terminal.md](terminal.md)). A file: from its offset, read from the disk; 0 at its end. −EBADF, −EISDIR (a directory: use `getdents`), −EIO (a disk error), −EFAULT, −EINVAL (length > 4096), −EINTR (Ctrl+C while it waited) |
| 3 | `open` | path, length, flags | fd ≥ 3 for the file or directory at the path (from the cwd if relative; [ext2.md](ext2.md#paths)). The flags are checked first: −EROFS (a write flag), −EINVAL (an unknown flag). Then the [path errors](#path-errors), −ENXIO (a symlink or device), −ENOTDIR (`O_DIRECTORY` on a file), −EMFILE (8 fds in use), −EIO, −EFAULT, −EINVAL (not UTF-8) |
| 4 | `close` | fd | 0. −EBADF |
| 5 | — | | −ENOSYS. Was `listdir` (step 15), replaced by `getdents` |
| 6 | `exec` | command line, length | The pid of a new child running the line's program, with the rest as its arguments ([process.md](process.md#start-spawn)). The child gets the caller's cwd. The program is a path from the cwd if it holds a `/` (`./hello`), else `/bin/NAME`. −ENOENT, −ENOTDIR (a component of the path is a file), −ENOEXEC (not a valid ELF, or not a regular file), −ENAMETOOLONG, −EIO (reading its first page failed), −EAGAIN (no task slot, or the process table full), −ENOMEM, −EINVAL (empty, over 128 bytes, or not UTF-8), −EFAULT |
| 7 | `wait` | pid, pointer to a 32-bit status value | Blocks until child `pid` ends: 0 if it exited (the value: its code), 1 if it was killed (the value: the exception number, 0 for Ctrl+C). −ECHILD (not its child, or already collected), −EFAULT, −EINTR (Ctrl+C asked for the caller's own end) |
| 8 | `interrupt_mode` | mode | 0. What Ctrl+C does to the caller: 0 ends it (the default), 1 gives it the byte 0x03 on fd 0 instead (step 14, the shell; [user-mode.md](user-mode.md#ctrlc)). −EINVAL (another value). Ignored for a task that is not a process |
| 9 | `chdir` | path, length | 0: the directory at the path becomes the caller's cwd. The [path errors](#path-errors), −ENOTDIR (not a directory), −EIO, −EFAULT. The cwd is unchanged on an error |
| 10 | `getcwd` | buffer, size | The cwd's absolute path copied to the buffer (no NUL), its length returned. −ERANGE (does not fit; nothing written), −EFAULT |
| 11 | `getdents` | fd, buffer, size | [Records](#getdents-records) of the directory open as `fd`, from the fd's offset, as many whole ones as fit in `size` bytes (at most 4096 are used; a larger size is not refused); the bytes written, 0 at the end. −EBADF, −ENOTDIR (not a directory, or fd 0–2), −EINVAL (not even one record fits, or the offset is inside a record), −EIO, −EFAULT |
| 12 | `stat` | path, length, buffer | 0: [`struct stat`](#struct-stat) of the path written to the buffer. The buffer is checked first (−EFAULT). Then the [path errors](#path-errors), −EIO. A symlink or device gives its own inode |
| 13 | `fstat` | fd, buffer | 0: `struct stat` of what `fd` refers to. fd 0–2: a character device (`S_IFCHR`), size 0, inode 0. −EBADF, −EFAULT |
| 14 | `lseek` | fd, offset (signed), whence | The new offset: from the start (`SEEK_SET` 0), the current offset (`SEEK_CUR` 1) or the end (`SEEK_END` 2). Past the end is allowed (a read there gives 0). For a directory, the offset `getdents` goes on from: 0 or a `d_off`. −EBADF, −ESPIPE (fd 0–2), −EINVAL (a bad whence or a result below 0), −EOVERFLOW (over 2 GiB − 1: the result must fit EAX) |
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
| `ESPIPE` | 29 |
| `EROFS` | 30 |
| `ERANGE` | 34 |
| `ENAMETOOLONG` | 36 |
| `ENOSYS` | 38 |
| `EOVERFLOW` | 75 |

`exec` starts a child and returns, so the caller goes on (there is no `fork`); `wait` collects it.

## `open` flags

| Flag | Value | Meaning |
|------|-------|---------|
| `O_RDONLY` | 0 | Read |
| `O_WRONLY`, `O_RDWR` | 1, 2 | −EROFS: the disk is read-only (until step 17). Access mode 3: −EINVAL |
| `O_CREAT`, `O_TRUNC`, `O_APPEND` | 0x40, 0x200, 0x400 | −EROFS |
| `O_DIRECTORY` | 0x10000 | −ENOTDIR unless the path is a directory |
| `O_NOCTTY`, `O_LARGEFILE`, `O_CLOEXEC` | 0x100, 0x8000, 0x80000 | Accepted and ignored: a C library passes them |

Any other bit gives −EINVAL. A write flag gives −EROFS before the path is looked up, so even for a
missing file.

## Path errors

The same for every call that takes a path (`open`, `chdir`, `stat`, `exec`), as POSIX says:

| Case | errno |
|------|-------|
| A component of the path is missing | −ENOENT |
| A component before the last is a file (`/hello.txt/x`) or a symlink (not followed) | −ENOTDIR |
| A trailing `/` on a file (`/hello.txt/`) | −ENOTDIR |
| An empty path | −ENOENT |
| Over 255 bytes | −ENAMETOOLONG |

## `struct stat`

Eleven 32-bit values, 44 bytes, from the inode (`ext2::stat_bytes`):

| Offset | Field | From the inode |
|--------|-------|----------------|
| 0 | `st_ino` | number |
| 4 | `st_mode` | type bits and permissions: `S_IFREG` 0x8000, `S_IFDIR` 0x4000, `S_IFCHR` 0x2000, `S_IFLNK` 0xA000 (`S_IFMT` 0xF000) |
| 8 | `st_nlink` | links |
| 12 | `st_uid` | owner |
| 16 | `st_gid` | group |
| 20 | `st_size` | size in bytes |
| 24 | `st_blocks` | `i_blocks`: the space taken, in 512-byte units |
| 28 | `st_blksize` | 1024 |
| 32, 36, 40 | `st_atime`, `st_mtime`, `st_ctime` | times |

## `getdents` records

| Offset | Field | Size |
|--------|-------|------|
| 0 | `d_ino` | 4 |
| 4 | `d_off` | 4: the directory offset of the *next* record (for `lseek`) |
| 8 | `d_reclen` | 2: this record's length, a multiple of 4 |
| 10 | `d_type` | 1: `DT_REG` 8, `DT_DIR` 4, `DT_LNK` 10, `DT_CHR` 2, `DT_BLK` 6, `DT_FIFO` 1, `DT_SOCK` 12, `DT_UNKNOWN` 0 |
| 11 | `d_name` | the name, a NUL, zeros to a multiple of 4 |

The longest record is 268 bytes. `.` and `..` are included, as in POSIX; entries with inode 0 are
skipped. The kernel builds one record at a time in a 268-byte stack buffer and copies it out: no
heap buffer, so no allocation can fail. The fd's offset moves past the last record written.

## User pointers

**The check** (`user::check_range(start, length, writable)`): the range does not wrap, ends at or
below 0xC0000000, and every page in it has PRESENT | U/S (and R/W when the kernel will write
there) in both its PDE and its PTE (`paging::user_page`). CR0.WP makes the kernel fault on a
read-only page, so `read`, `wait`, `getcwd`, `getdents`, `stat` and `fstat` check writable.

| Rule | Why |
|------|-----|
| The whole range is checked before anything is done | A bad buffer has no effect: `write` prints nothing, `read` takes no key |
| Paths and command lines are copied into a kernel buffer once, then used from there | A change in user memory afterwards cannot affect the kernel |
| Data goes through a 256-byte kernel buffer | One copy loop, the same for every call |
| The pages cannot vanish between the check and the copy | Only the process itself changes its user mappings (one task per process, no `munmap`), and it is ended only in its own task |

## Tests

| Test | Checks |
|------|--------|
| `an_unknown_syscall_is_enosys` | Number 99; number 5 (was `listdir`); `exit` from ring 0 |
| `write_checks_its_arguments` | Too long, a kernel address, length 0, fd 0 and fd 3 |
| `the_other_syscalls_check_their_arguments` | A bad fd, a kernel buffer for `read`, `open`, `exec`, `wait`; a too-long name and line; an empty path; a write flag → −EROFS before the lookup; an unknown flag |
| `the_step_16_syscalls_check_their_arguments` | `chdir`, `getcwd`, `getdents`, `stat`, `fstat`, `lseek`: bad pointers, bad fds, fd 0–2, −ERANGE. The kernel tests run as task 0, which has no fd table, no cwd and no user memory for a path, so only the checks before the lookup; the inner functions have their own tests (`path.rs`, `ext2.rs`, `process.rs`) |
| The programs ([user-mode.md](user-mode.md#the-test-programs)) | Each syscall from ring 3: `cat`, `ls`, `stat`, `fstest`, `parent`, `readkey`, `badptr` |
