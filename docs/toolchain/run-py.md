# `run.py`: boot the kernel in QEMU

[`run.py`](../../run.py) checks a kernel ELF, then starts `qemu-system-i386` as a 486 PC with it
loaded.

| Phase | What happens |
|-------|--------------|
| 0. Tools | Exits with status 2 and one line if `qemu-system-i386` is missing |
| 1. Check | Runs [`tools/check_elf.py`](check-elf.md). If it fails, prints the result and exits with its status without booting. QEMU can't be relied on to catch instructions a 486 lacks (see below), so the static check always runs first |
| 1b. User programs | Step 12: `cargo build -q -p user --target-dir target/user` (`$CARGO`, else `cargo` on the PATH, else `~/.cargo/bin/cargo`), then `check_elf.py --user` on each. The programs are the `[[bin]]` names in `user/Cargo.toml`. A failed build or check: exit 2 without booting. `--no-user` skips this phase ([user programs](#user-programs)) |
| 2. Disk copy | Step 17: the built image is copied to `NAME.run.PID.img`, the disk this run's QEMU writes to ([the disk](#the-disks-copy-and-e2fsck-step-17)) |
| 3. Boot | Prints the full QEMU command line to stderr, then runs QEMU as a child with this terminal. QEMU's exit status is the status. Until step 17 `run.py` replaced itself with QEMU (`os.execvp`); it now stays, to check and remove the copy after |
| 4. Check | `e2fsck -fn` on the copy, then the copy is removed |

## Usage

| Command | Effect |
|---------|--------|
| `./run.py <kernel>` | Boot in a QEMU window; serial output (COM1) in this terminal |
| `./run.py <kernel> --headless` | No window; serial and the QEMU monitor share this terminal |
| `./run.py <kernel> --gdb` | Start paused and wait for gdb on 127.0.0.1:1234 |
| `./run.py <kernel> --gdb-socket <path>` | The same, on a Unix socket; the visualiser's [rsp.py](../viz/rsp.md) uses this |
| `./run.py <kernel> --monitor-socket <path>` | The QEMU monitor on a Unix socket, for a script: [`test_keyboard.py`](test-keyboard.md) types keys with `sendkey` and reads the screen with `xp`. The machine is not paused |
| `./run.py <kernel> --serial-file <log> --serial-socket <path>` | COM1 also on a Unix socket, to type into the kernel's command line; the log file still gets everything COM1 writes. [`test_command_line.py`](test-command-line.md) uses it |
| `./run.py <kernel> --no-user` | Boot without building or loading the user programs (`run` then answers `no user programs`) |
| `./run.py <kernel> --trace` | Log every interrupt and CPU reset to stderr |
| `./run.py <kernel> --serial-file <path>` | COM1 to a file instead of the terminal (the tests use this) |
| `./run.py <kernel-HASH>`, `./run.py <kernel> --test [--timeout S]` | [Test mode](#test-mode): pass or fail |
| `./run.py <kernel> --exec-log <path> [--one-insn] [--dfilter <range>]` | Log every executed block (or instruction) to a file or named pipe; the visualiser's [record.py](../viz/record-and-trace.md) uses this |

The flags combine, e.g. `--headless --gdb`. Cargo uses it as the runner, so `cargo run -- <flags>`
calls it with the built ELF; `cargo test` calls it with the test build (see [cargo-config.md](cargo-config.md)).

## Test mode

`cargo test` passes the kernel's test build, whose file name ends in a 16-digit hex hash
(`kernel-59654ee2930c4cb2`; `cargo run` passes plain `kernel`). `--test` forces test mode for any
name. The kernel runs its tests and reports through `isa-debug-exit` (see
[testing.md](../kernel/testing.md)).

| Step | What happens |
|------|--------------|
| QEMU options | `-display none -serial stdio`: no window, COM1 in this terminal with no monitor mixed in |
| Run | QEMU as a child process (not `exec`), stdin closed, at most `--timeout` seconds (default 60) |
| Status 33 | Every test passed: exit 0 |
| Status 35 | A test failed: exit 1 |
| Status 0 | No test result (a triple fault under `-no-reboot`, or a shutdown): exit 1 |
| Timeout | QEMU is killed: exit 1 |
| The disk not clean | `e2fsck` found errors in what the kernel wrote: exit 1 with its output, even after status 33 |
| `run.py` stopped | SIGTERM or SIGHUP (cargo test killed, a CI job cancelled): QEMU is killed, exit 128 + the signal. Ctrl+C: the same. On Linux the child also has `PR_SET_PDEATHSIG`, so even `kill -9` of `run.py` takes QEMU with it |

Each case prints one `run.py:` line to stderr saying which it was.

**Debugging a test kernel:** a debug option (`--gdb`, `--gdb-socket`, `--monitor-socket`,
`--trace`, `--exec-log`, `--serial-file`, `--serial-socket`) turns the automatic test mode off. The test build then boots as usual, the tests
run, and QEMU exits with 33 or 35 as its own status. So `cargo test -- --gdb` waits for gdb, and the
visualiser's `server.py target/.../kernel-HASH` can drive it. `--test` together with a debug option
is an error.

## User programs

The [`user/` crate](../user/README.md) is built in its own target directory, `target/user`: a
`cargo test` that runs `run.py` holds the lock on `target/`, and a nested build there would wait
for it forever. Cargo's own cache makes the build quick when nothing changed (about 0.1 s).

Step 15: `build_disk` makes an ext2 image, `target/user/disk.img`, which QEMU attaches as the
primary IDE disk. The kernel reads it with its ATA driver ([ata.md](../kernel/ata.md)) and ext2
file system ([ext2.md](../kernel/ext2.md)). (Step 13 passed a tar archive as a Multiboot module, the
ramdisk; step 13f put the tar archive on the disk.)

| Step | What |
|------|------|
| 1. Entries (`disk_entries`) | `bin/` and every program as `bin/NAME` (mode 0755), then `user/files/` with its folders (sorted; files 0644, folders 0755). In test mode also `test/big.bin`: 300 KiB in which each 4-byte value holds its offset / 4, so the kernel tests reach the double-indirect blocks. A path over 255 bytes, or one given twice (a `user/files/bin/`), is refused (`ValueError`) |
| 2. Archive (`archive`) | A ustar archive (`tarfile.USTAR_FORMAT`: Python's default, PAX, adds extra entries), owner 0:0, mtime 0, written next to the image as `disk.root.PID.tar` and removed after `mke2fs` |
| 3. Image | `mke2fs -q -F -t ext2 -b 1024 -I 128 -m 0 -O none,filetype -U <fixed> -E hash_seed=<fixed> -L os -d disk.root.PID.tar disk.img.PID.tmp SIZE`, with `SOURCE_DATE_EPOCH=0`; then renamed over `disk.img`, so a QEMU still running from the old image keeps a whole file. The process id (PID) keeps two `run.py` at once from writing the same temporary files. Both temporary files are removed whatever happens, also on Ctrl+C or a failed `mke2fs` |
| Size (`disk_size_kib`) | The files' total × 1.25 plus 1 MiB of room for what the guest writes (step 17), rounded up to 64 KiB |
| Inodes (`disk_inodes`, `mke2fs -N`) | One per entry plus 128 for the files and folders the guest makes |
| Test mode | `disk.test.img` (with `test/big.bin`), so a `cargo test` and a QEMU script at the same time never rebuild each other's file |

| `mke2fs` detail | Why |
|-----------------|-----|
| `-d` with a tar archive, not a folder | A folder gives every file the host user's uid and gid; the archive says 0:0. Needs e2fsprogs 1.47.1 or later built with libarchive; if `mke2fs` refuses, run.py exits 2 and says so |
| `SOURCE_DATE_EPOCH=0`, fixed UUID and hash seed | The same input gives the same bytes: every time in the image is 0, also "created" (`E2FSPROGS_FAKE_TIME` does not reach that one) |
| `-b 1024 -I 128 -O none,filetype` | 1 KiB blocks, 128-byte inodes, no feature but `filetype`: what the kernel reads |
| `-m 0` | No blocks reserved for root |
| The "128-byte inodes cannot handle dates beyond 2038" warning | Printed even with `-q`; times are 0 here. Output is shown only on failure, without that line |
| `mke2fs` not on the PATH | Looked for in `/usr/sbin` and `/sbin` too; missing: exit 2, "install e2fsprogs" |

`/lost+found` is in every image: `mke2fs` makes it, and `e2fsck` wants it.

## The disk's copy and `e2fsck` (step 17)

The kernel writes the disk from step 17. Each run gets its own copy, so every run starts from the
freshly built image and no run depends on an earlier one.

| Step | What |
|------|------|
| Copy (`run_copy`) | `disk.img` → `disk.run.PID.img` (`disk.test.run.PID.img` in test mode), next to it. First, copies whose process is gone (a `run.py` killed with `-9`) are removed |
| Run | QEMU gets the copy, writable (no `snapshot=on`) |
| Check (`check_disk`) | After QEMU exits: `e2fsck -fn` on the copy (`-f` check even a clean one, `-n` change nothing). Errors: in test mode `run.py` exits 1 with `e2fsck`'s output; otherwise a `run.py: warning: …` line. `e2fsck` missing: a note, no check |
| Remove | In `finally`: also on an error, Ctrl+C or SIGTERM. Stopped by a signal, `run.py` skips the check: a half-written disk is expected then |

| Signal | What `run.py` does |
|--------|--------------------|
| SIGTERM, SIGHUP | Sends SIGTERM to QEMU (in test mode: SIGKILL), waits for it, removes the copy, exits 128 + the signal. A second signal kills QEMU. The handler only signals QEMU: the main code is inside `qemu.wait()`, which holds the lock a `wait()` in the handler would wait for forever |
| SIGINT (Ctrl+C) | Ignored while QEMU runs: the terminal sends it to QEMU too (one process group), and QEMU exits on it. Then the copy is checked and removed as usual |
| SIGKILL | Cannot be caught. On Linux QEMU dies with `run.py` (`PR_SET_PDEATHSIG`); the copy is left and removed by the next run |

A disk path containing `,` is refused (it is the `-drive` separator). `--no-user` builds nothing and attaches no disk.

## QEMU options it uses

| Option | Meaning |
|--------|---------|
| `-cpu 486` | Emulate a 486. **Not a complete check**: QEMU 10.2 raises #UD (invalid opcode) for `cmov`, `cmpxchg8b` and SSE, but runs `rdtsc`, `cpuid`, MMX, long `nop` and x87 (its 486 has an FPU). That is why `check_elf.py` runs first |
| `-m 32M` | 32 MiB of RAM, plenty for this OS and small enough to keep memory maps readable |
| `-kernel <elf>` | QEMU's built-in Multiboot 1 loader: reads the Multiboot header, loads the 32-bit ELF at its physical address, and jumps to it in protected mode (see [boot.md](../kernel/boot.md)) |
| `-drive file=<disk.run.PID.img>,format=raw,if=ide,index=0,media=disk` | (unless `--no-user`) The user programs and files as the primary IDE disk, writable: this run's copy of the image. Until step 17 it was the image itself with `snapshot=on` (writes to a temporary file) |
| `-nic none` | No network card. QEMU adds an e1000 by default, whose boot ROM runs before the kernel; the OS has no network driver |
| `-no-reboot` | On a triple fault, exit instead of rebooting in a loop. QEMU exits with status 0, so a status of 0 alone never means success (test mode checks the `isa-debug-exit` value instead) |
| `-no-shutdown` | (`--gdb`, `--gdb-socket`, `--trace`) Together with `-no-reboot`: on a triple fault, stop the CPU but keep QEMU running, so gdb and the monitor can still inspect the machine |
| `-device isa-debug-exit,iobase=0xf4,iosize=0x04` | Writing value `v` to I/O port `0xf4` exits QEMU with status `(v << 1) \| 1`. Kernel tests use it to report pass or fail (step 4) |
| `-serial stdio` | COM1 goes to this terminal |
| `-serial file:<path>` | (`--serial-file`) COM1 goes to a file. A file never fills up like a pipe, so a chatty kernel can't block QEMU |
| `-display none -serial mon:stdio` | (`--headless`) no window; COM1 and the monitor share this terminal |
| `-gdb tcp:127.0.0.1:1234 -S` | (`--gdb`) gdb stub on port 1234, CPU paused at start. Not `-s`: that listens on every network interface, so another machine on the network could control the emulator |
| `-gdb unix:<path>,server=on,wait=off -S` | (`--gdb-socket`) gdb stub on a Unix socket, CPU paused. In a mode-700 directory only its owner can connect, and it never clashes with port 1234. Refused together with `--gdb`, for a path with `,` (QEMU's option separator), and for a path over 107 bytes (the Unix socket limit). QEMU makes the socket mode 755: the caller makes the directory |
| `-monitor unix:<path>,server=on,wait=off` | (`--monitor-socket`) the monitor's text commands (HMP) on a Unix socket. Same rules as the gdb socket: a mode-700 directory of the caller's, no `,`, at most 107 bytes. Combines with either gdb stub |
| `-chardev socket,id=com1,path=<path>,server=on,wait=off,logfile=<log> -serial chardev:com1` | (`--serial-socket`, with `--serial-file` as the log) COM1 on a Unix socket. A client gets only output written after it connects; the log gets all output (not the input), with or without a client. Needs `--serial-file`; same path rules as the other sockets, and no `,` in the log path |
| `-d int,cpu_reset` | (`--trace`) log interrupts and resets, the first thing to check after a triple fault |
| `-d exec,nochain -D <path>` | (`--exec-log`) one line per executed translation block, with its linear address; `nochain` so chained blocks are logged too. QEMU has one log, so this and `--trace` exclude each other |
| `-accel tcg,one-insn-per-tb=on` | (`--one-insn`) one instruction per block, so the exec log has a line per instruction. Several times slower |
| `-dfilter <start>+<size>` | (`--dfilter`) log only blocks in this address range, e.g. the kernel's `0x100000+0x1b000`. `--one-insn` and `--dfilter` without `--exec-log` are refused |

## The QEMU monitor

The monitor inspects the emulated machine: `info registers`, `info tlb` (page mappings),
`info mem`, `x/16x 0xb8000` (dump memory), `quit`.

| Mode | How to reach it |
|------|-----------------|
| Window | `Ctrl+Alt+2` (back to the screen: `Ctrl+Alt+1`), or View → compatmonitor0 |
| `--headless` | `Ctrl+A` then `C` toggles between serial and monitor; `Ctrl+A` then `X` quits |

## Debugging with gdb

```sh
cargo run -- --gdb                                                   # terminal 1
gdb target/i486-os/debug/kernel -ex 'target remote 127.0.0.1:1234'   # terminal 2
```

In gdb: `break kernel::kmain`, `continue`, `stepi`, `info registers`, `x/8i $eip`.

## Unit tests

[`tools/test_run.py`](../../tools/test_run.py) (42 tests, no QEMU): the user programs (`-drive`
for the disk, none with `--no-user`, the `,` refusal, the names from `user/Cargo.toml`, a mocked build in
`main`, the disk: order, plain ustar, repeatable bytes, whole sectors, the `.tmp` renamed, long and repeated names refused), the gdb stub, monitor and
serial socket options and their refusals, the exec log options, and test mode: which file names count as a test build, the QEMU
options, the refused debug options, the status → pass/fail mapping, and `run_test` on a stand-in
command that exits 33 or 35 or sleeps past the timeout; SIGTERM to a runner stops its child; a
debug option boots a test kernel as usual, and `--test` with one is refused. Step 17: the disk is a
copy named `disk.run.PID.img`, removed after QEMU exits and when `run.py` is stopped; a dirty disk
fails a test run and only warns otherwise; copies of dead runs are removed; size and inode count.
