# Steps

The OS is built in small steps. Each ends with something that runs and can be checked. Docs and
code comments refer to these numbers.

| # | Step | State |
|---|------|-------|
| 0 | Toolchain: pinned nightly, custom i486 target, QEMU launcher | done |
| 1 | Freestanding binary: `no_std`, `no_main`, linked at 1 MiB | done |
| 2 | Boot: Multiboot 1 header, asm `_start` sets a stack and calls `kmain` | done |
| 3 | Output: serial port (COM1), VGA text screen, `println!`, panic messages | done |
| 4 | Test harness: kernel tests run inside QEMU, pass or fail via the exit code | done |
| 5 | GDT: our own segment descriptors, ring 0 and ring 3 | done |
| 6 | TSS, IDT and CPU exceptions (divide error, page fault, double fault, ...) | done |
| 7 | Hardware interrupts: PIC, timer (PIT), keyboard | done |
| 7b | Optional: kernel command line (`help`, `time`, `uptime`, `clear`, `echo`, `reboot`, `halt`), typed on the keyboard or over COM1 | done |
| 8 | Physical memory: Multiboot memory map, frame allocator, reserved ranges | done |
| 9 | Paging, and moving the kernel to the higher half (0xC0000000) | done |
| 10 | Kernel heap: `Box`, `Vec`, `String` | done |
| 11 | Kernel tasks: context switch, round-robin scheduler | done |
| 12 | User mode (ring 3) and syscalls (`int 0x80`); user programs as Multiboot modules, a minimal ELF loader | done |
| 13 | Programs and files: ramdisk, a page directory per process, blocking, processes with `exec` and `wait`, Ctrl+C; 13f: the files on an ATA disk instead of the ramdisk | done |
| 14 | Shell, running in ring 3: `sh`, started with `run sh`; syscall 8 lets it take Ctrl+C as a byte | done |
| 15 | POSIX file system: ext2 instead of tar, read-only; programs in `/bin`, paths, `listdir(path)` | done |
| 16 | POSIX syscalls for reading: a current directory, `chdir`, `getcwd`, `getdents`, `stat`, `fstat`, `lseek`, `open` with flags; `cd` and `pwd` in `sh` | done |
| 17 | Writing ext2: ATA write, block and inode allocation, `write` to files, `O_CREAT`/`O_EXCL`/`O_TRUNC`/`O_APPEND`, `unlink`, `mkdir`, `rmdir`; `mkdir`, `rm`, `rmdir`, `touch`, `cp`, `put`; `run.py` checks the disk with `e2fsck` | done |
| 18 | A memory syscall (`brk`), then a C library | |
| 19 | Optional: our own two-stage bootloader instead of Multiboot | |

## Decisions that shape the code

| Decision | Choice |
|----------|--------|
| CPU | 486 (`cpu: i486`). QEMU's lowest CPU model is a 486, and it has `cmpxchg` for atomics. The design stays close to the 386 |
| Boot | Multiboot 1 via QEMU `-kernel` until step 15 |
| Kernel address | Identity-mapped at 1 MiB up to step 8, higher half (0xC0000000) from step 9 |
| Privilege | Ring 0 for the kernel, ring 3 for user programs and the shell; rings 1 and 2 unused |
| Crates | Write what teaches something ourselves (GDT, IDT, paging, allocator); allow small utility crates such as `spin` and `bitflags` |
| Debugging | gdb and the QEMU monitor |
