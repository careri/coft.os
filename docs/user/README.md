# User programs

Step 12. The [`user/`](../../user) crate holds the programs that run in ring 3
([user-mode.md](../kernel/user-mode.md)): a small library and one binary per program. Each binary
is its own ELF file; `run.py` packs them, with the data files in `user/files/`, into the ramdisk
(step 13, [ramdisk.md](../kernel/ramdisk.md)), which QEMU loads as a Multiboot module.

## Files

| File | Purpose |
|------|---------|
| [`user/Cargo.toml`](../../user/Cargo.toml) | The crate: a library and the binaries `hello`, `badptr`, `cli`, `port`, `kmem`, `ownmem`, `readkey`; no tests of its own. `run.py` reads the binary names from here |
| [`user/build.rs`](../../user/build.rs) | Passes `linker.ld` and `--strip-debug` to the linker |
| [`user/files/`](../../user/files) | Data files packed into the ramdisk next to the programs: `hello.txt` |
| [`user/linker.ld`](../../user/linker.ld) | Everything from 0x00400000, each section on its own page |
| [`user/src/lib.rs`](../../user/src/lib.rs) | Syscall wrappers, `entry!`, the panic handler |
| [`user/src/bin/*.rs`](../../user/src/bin) | The programs |

## The library

| Item | What |
|------|------|
| `exit(code) -> !` | Syscall 0: `int 0x80` with EAX = 0, EBX = code |
| `write(&[u8]) -> i32` | Syscall 1: bytes printed, or −errno |
| `read(fd, &mut [u8]) -> i32` | Syscall 2 (step 13): fd 0 waits for a key; the count, or −errno |
| `unsafe write_raw(ptr, len)` | `write` with any pointer; the kernel checks it (`badptr` uses it) |
| `EXIT`, `WRITE`, `READ`, `EBADF`, `EFAULT`, `EINVAL`, `ENOSYS` | The numbers, as in the kernel's `syscall.rs` |
| `entry!(main)` | Defines `_start`: calls `main() -> i32`, then `exit` with the result |
| Panic handler | `exit(-1)` |

The crate is `no_std` and each binary `no_main`; there is no C runtime and no allocator. The
syscall ABI is described in [user-mode.md](../kernel/user-mode.md#syscalls).

## Building

```sh
cargo build -p user --target-dir target/user      # what run.py runs before every boot
```

| Point | Why |
|-------|-----|
| Same target (`i486-os.json`, build-std) | From the workspace's `.cargo/config.toml` |
| `default-members = ["kernel"]` | `cargo build`, `cargo test`, `cargo run` still mean the kernel |
| Own target directory `target/user` | A `cargo test` that is running holds the lock of `target/`; `run.py` is called from inside it |
| `--strip-debug` | Debug info is mostly `core`'s, ~700 KB a program. QEMU puts modules in low RAM right after the kernel, inside the 4 MiB the boot mapping covers, which `paging::init` needs for its page tables. Stripped, a program is 5–12 KB; its symbols stay |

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

## Adding a program

| Step | |
|------|-|
| 1 | `user/src/bin/NAME.rs`: `#![no_std]`, `#![no_main]`, `user::entry!(main);`, `fn main() -> i32` |
| 2 | A `[[bin]]` entry in `user/Cargo.toml` (`test = false`, `bench = false`) |
| 3 | Boot with `run.py`; `run` lists it, `run NAME` starts it. The ramdisk keeps at most 32 files, names up to 31 bytes |
