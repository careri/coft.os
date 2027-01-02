# File programs

Step 17. Small programs that change the disk, one per job, as on Unix. They use the writing
syscalls ([syscalls.md](../kernel/syscalls.md): `open` with `O_CREAT`, `write`, `unlink`, `mkdir`,
`rmdir`). Each takes paths from the cwd if relative, and exits 0 or a negative error, with a line
`NAME: PATH: error N` for each path that fails. Without arguments each prints its usage and exits 1.

| Program | Does | Errors |
|---------|------|--------|
| [`mkdir DIR…`](../../user/src/bin/mkdir.rs) | Makes each directory, mode 0755; the parent must exist (no `-p`) | −EEXIST, −ENOENT, −ENOSPC |
| [`rm FILE…`](../../user/src/bin/rm.rs) | Removes each file; an open one goes at its last `close` | −EISDIR (use `rmdir`), −ENOENT |
| [`rmdir DIR…`](../../user/src/bin/rmdir.rs) | Removes each empty directory | −ENOTEMPTY, −EBUSY (a process's cwd, `/`), −ENOTDIR |
| [`touch FILE…`](../../user/src/bin/touch.rs) | Makes each missing file, empty, mode 0644 (`open` with `O_WRONLY \| O_CREAT`, then `close`). An existing file is left as it is: its times do not change (no `utime` syscall yet) | −EISDIR, −ENOENT |
| [`put FILE TEXT…`](../../user/src/bin/put.rs) | Writes the text after the file name and a newline to the file, made if missing, emptied if it exists (`O_TRUNC`). The text is the rest of the line as typed, spaces inside kept | −ENOSPC (the disk is full), −EISDIR |
| [`cp SOURCE DEST`](../../user/src/bin/cp.rs) | Copies a file, 512 bytes at a time through a buffer in `.bss` (not the one-page stack). DEST is made or emptied; it must be a file path, not a folder to copy into | The source's or DEST's error, −ENOSPC |

`put` and `cp` go on after a short write from where it stopped; a write of 0 bytes counts as
−ENOSPC.

```
$ mkdir /d
$ put /d/a hi there
$ cp /d/a /d/b
$ ls /d
a
b
[2]
$ cat /d/b
hi there
$ rmdir /d
rmdir: /d: error -39
[-39]
$ rm /d/a /d/b
$ rmdir /d
```

Nothing survives a reboot: every run of `run.py` starts from the freshly built image
([run-py.md](../toolchain/run-py.md#the-disks-copy-and-e2fsck-step-17)).

## `wtest`

[`wtest`](../../user/src/bin/wtest.rs) checks the writing syscalls from ring 3, in a folder `/wt` it
makes first and removes at the end. Each check that fails prints `wtest: check N failed` and sets
bit N of the exit code; 0 means all passed. If `/wt` cannot be made it exits −1.

| Bit | Checks |
|-----|--------|
| 0 | `O_RDWR \| O_CREAT \| O_EXCL` makes `/wt/a`; write 11 bytes, read them back; a file, mode 0644, 1 link |
| 1 | `lseek` to 6 and write over the middle; the size stays 11 |
| 2 | A write at 3000: the gap reads as zeros; size 3001 |
| 3 | `O_APPEND`: after `lseek` to 0 the write still goes to the end |
| 4 | `O_TRUNC`: size 0, no blocks |
| 5 | `O_CREAT \| O_EXCL` on an existing file: −EEXIST; `O_CREAT` alone opens it |
| 6 | `read` on an `O_WRONLY` fd and `write` on an `O_RDONLY` fd: −EBADF |
| 7 | A directory opened for writing: −EISDIR, also with `O_CREAT` |
| 8 | `mkdir`: two links, the parent one more, `..` is the parent; again: −EEXIST; `rmdir` undoes it |
| 9 | `rmdir` non-empty: −ENOTEMPTY; `rmdir` of a file: −ENOTDIR; `unlink` of a directory: −EISDIR; names in a missing folder: −ENOENT |
| 10 | An unlinked file stays readable and writable through its fd; its name is gone at once |
| 11 | A 280 KiB file, each KiB filled with its number (past 268 KiB: double-indirect blocks); KiB 0, 11, 12, 267, 268 and 279 read back; removed |
| 12 | `/wt/a` and `/wt` removed |

The kernel tests run it and check that the free block and inode counts are the same after
(`user.rs`); [`test_user.py`](../toolchain/test-user.md) runs it from the command line.
