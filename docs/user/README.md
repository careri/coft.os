# User programs

Step 12. The [`user/`](../../user) crate holds the programs that run in ring 3
([user-mode.md](../kernel/user-mode.md)): a small library and one binary per program. Each binary
is its own ELF file; `run.py` puts them in `/bin` of an ext2 image, `disk.img`, with the data files
in `user/files/` at `/`, and QEMU attaches it as the primary IDE disk (step 15,
[ext2.md](../kernel/ext2.md)).

## Files

| File | Purpose |
|------|---------|
| [`user/Cargo.toml`](../../user/Cargo.toml) | The crate: a library and the binaries `hello`, `badptr`, `cli`, `port`, `kmem`, `ownmem`, `readkey`, `cat`, `ls`, `parent`, `spin`, `sh`, `stat`, `fstest`, `mkdir`, `rm`, `rmdir`, `touch`, `cp`, `put`, `wtest`; no tests of its own. `run.py` reads the binary names from here |
| [`user/build.rs`](../../user/build.rs) | Passes `linker.ld` and `--strip-debug` to the linker |
| [`user/files/`](../../user/files) | Data files packed into the disk next to the programs: `hello.txt` |
| [`user/linker.ld`](../../user/linker.ld) | Everything from 0x00400000, each section on its own page |
| [`user/src/lib.rs`](../../user/src/lib.rs) | Syscall wrappers, `entry!`, the panic handler |
| [`user/src/bin/*.rs`](../../user/src/bin) | The programs; [`sh.rs`](../../user/src/bin/sh.rs) is the shell ([shell.md](shell.md)); the file programs and `wtest`: [files.md](files.md) |

## The library

| Item | What |
|------|------|
| `exit(code) -> !` | Syscall 0: `int 0x80` with EAX = 0, EBX = code |
| `write(fd, &[u8]) -> i32` | Syscall 1: bytes written to fd 1 or 2 (screen and COM1) or to a file opened for writing (step 17; fewer on a full disk), or −errno |
| `print(&str)`, `print_number(i32)` | `write` to fd 1; a number in decimal |
| `read(fd, &mut [u8]) -> i32` | Syscall 2 (step 13): fd 0 waits for a key; a file gives 0 at its end; the count, or −errno |
| `open(path, flags) -> i32`, `close(fd) -> i32` | Syscalls 3, 4: a file or directory (from the cwd if relative) with `O_RDONLY`, `O_WRONLY`, `O_RDWR`, `O_CREAT`, `O_EXCL`, `O_TRUNC`, `O_APPEND`, `O_DIRECTORY`; the fd (≥ 3), or −errno |
| `unlink(path)`, `mkdir(path)`, `rmdir(path) -> i32` | Syscalls 15–17 (step 17): remove a file, make a directory, remove an empty one; 0, or −errno |
| `print_error(program, path, error)` | Prints `PROGRAM: PATH: error N` |
| `chdir(path) -> i32`, `getcwd(&mut [u8]) -> i32` | Syscalls 9, 10 (step 16): set the cwd; its path copied (no NUL) and its length, −ERANGE if it does not fit |
| `getdents(fd, &mut [u8]) -> i32`, `Dirents::new(&bytes)` | Syscall 11: records of an open directory from where the last call stopped; the bytes, 0 at the end. `Dirents` iterates them as `Dirent { inode, next, kind, name }`, `is_dot()` for `.` and `..` |
| `stat(path)`, `fstat(fd) -> Result<Stat, i32>` | Syscalls 12, 13: a `#[repr(C)] Stat` (`ino`, `mode`, `nlink`, `uid`, `gid`, `size`, `blocks`, `blksize`, `atime`, `mtime`, `ctime`) |
| `lseek(fd, offset, whence) -> i32` | Syscall 14: `SEEK_SET`, `SEEK_CUR`, `SEEK_END`; the new offset |
| `PATH_MAX`, `NAME_MAX`, `DIRENT_MAX` | 255, 255: the longest path and name; 268: the longest `getdents` record |
| `O_*`, `SEEK_*`, `S_IF*`, `DT_*` | Flags, whence and type values (Linux's) |
| `exec(line) -> i32` | Syscall 6: starts `line` (program name and arguments) as a child; its pid, or −errno |
| `wait(pid) -> Result<Status, i32>` | Syscall 7: blocks until child `pid` ends: `Exited(code)` or `Killed(exception)` |
| `interrupt_mode(mode) -> i32` | Syscall 8 (step 14): `MODE_KILL` (0, the default) or `MODE_BYTE` (1, Ctrl+C arrives as 0x03 on fd 0); 0, or −EINVAL |
| `unsafe syscall(n, a, b, c)`, `unsafe write_raw(fd, ptr, len)` | Any syscall; `write` with any pointer, which the kernel checks (`badptr` uses it) |
| `EXIT` … `RMDIR`, `ENOENT` … `EOVERFLOW`, `STDIN`, `STDOUT`, `STDERR` | The numbers, as in the kernel's `syscall.rs` |
| `arguments(line)` | A command line without its first word |
| `entry!(main)` | Defines `_start(line, length)`: makes the arguments (the command line after the program name) a `&str`, calls `main(args) -> i32`, then `exit` with the result |
| Panic handler | `exit(-1)` |

The crate is `no_std` and each binary `no_main`; there is no C runtime and no allocator. The
syscall ABI is described in [syscalls.md](../kernel/syscalls.md).

## Building

```sh
cargo build -p user --target-dir target/user      # what run.py runs before every boot
```

| Point | Why |
|-------|-----|
| Same target (`i486-os.json`, build-std) | From the workspace's `.cargo/config.toml` |
| `default-members = ["kernel"]` | `cargo build`, `cargo test`, `cargo run` still mean the kernel |
| Own target directory `target/user` | A `cargo test` that is running holds the lock of `target/`; `run.py` is called from inside it |
| `--strip-debug` | Debug info is mostly `core`'s, ~700 KB a program. Until step 13f QEMU put the programs in low RAM right after the kernel, inside the 4 MiB the boot mapping covers, which `paging::init` needs for its page tables. Stripped, a program is about 165 KB; its symbols stay |

## The linker script

| Section | Page flags the loader gives it |
|---------|--------------------------------|
| `.text` | Read-only, executable |
| `.rodata` | Read-only |
| `.data`, `.bss` | Writable |

Each starts on a 4 KiB boundary, so no page needs two kinds of flags (the loader handles it anyway:
a shared page gets the union). `.eh_frame` and `.comment` are dropped. The script fails the link if
a program grows past 0x00800000, the end of the program page table. `check_elf.py --user`
([check-elf.md](../toolchain/check-elf.md)) checks every program before each boot.

## The stack

One page, 4 KiB, at 0xBFFFF000, less the command line the kernel puts at its top (at most 128
bytes). It does not grow: a program that uses more (deep recursion, a large local array; the debug
build uses more stack than a release build) touches the unmapped page below and is killed with a
#PF ([user-mode.md](../kernel/user-mode.md#memory-a-page-directory-per-program)).

## Adding a program

| Step | |
|------|-|
| 1 | `user/src/bin/NAME.rs`: `#![no_std]`, `#![no_main]`, `user::entry!(main);`, `fn main(args: &str) -> i32` |
| 2 | A `[[bin]]` entry in `user/Cargo.toml` (`test = false`, `bench = false`) |
| 3 | Boot with `run.py`; `run` lists it, `run NAME` starts it (a name without `/` is looked for in `/bin`) |
