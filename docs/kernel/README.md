# Kernel

The kernel binary itself, step by step (see [steps.md](../steps.md)).

## Files

| File | Purpose | Doc |
|------|---------|-----|
| [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | Declares the `kernel` crate: one binary; `cargo test` runs its tests in QEMU | [cargo-toml.md](cargo-toml.md) |
| [`kernel/build.rs`](../../kernel/build.rs) | Hands the linker script to the linker, rejects unplaced sections | [linker-script.md](linker-script.md#how-the-script-reaches-the-linker) |
| [`kernel/linker.ld`](../../kernel/linker.ld) | Memory layout: `.multiboot`/`.boot` at 1 MiB, the rest linked at 0xC0101000 and loaded at 1 MiB, the guard page | [linker-script.md](linker-script.md) |
| [`kernel/src/main.rs`](../../kernel/src/main.rs) | `no_std`/`no_main`, `kmain`, `boot_done`, the idle loop, panic handler, test harness attributes | [freestanding.md](freestanding.md), [console.md](console.md), [interrupts.md](interrupts.md#turning-interrupts-on-the-idle-loop) |
| [`kernel/src/boot.rs`](../../kernel/src/boot.rs) | Multiboot 1 header, boot stack, asm `_start` that turns paging on and jumps to `_start_high`, which calls `kmain` | [boot.md](boot.md) |
| [`kernel/src/gdt.rs`](../../kernel/src/gdt.rs) | Our GDT: flat kernel and user segments, TSS slots; loads every segment register | [gdt.md](gdt.md) |
| [`kernel/src/tss.rs`](../../kernel/src/tss.rs) | The main TSS and the double-fault task (its own stack and entry) | [tss.md](tss.md) |
| [`kernel/src/idt.rs`](../../kernel/src/idt.rs) | The IDT: interrupt gates for exceptions and IRQs, a task gate for the double fault, the ring 3 trap gate 0x80 | [interrupts.md](interrupts.md) |
| [`kernel/src/interrupts.rs`](../../kernel/src/interrupts.rs) | Interrupt stubs 0–47 and 0x80, the frame (ring 0 and ring 3), the Rust handler, the double-fault task, the test hook | [interrupts.md](interrupts.md) |
| [`kernel/src/pic.rs`](../../kernel/src/pic.rs) | The 8259 PICs: remap to 32–47, mask, EOI, spurious IRQs | [interrupts.md](interrupts.md#hardware-interrupts-the-8259-pics) |
| [`kernel/src/irq.rs`](../../kernel/src/irq.rs) | IRQ dispatch: EOI, counts, the timer and keyboard handlers | [interrupts.md](interrupts.md#the-irq-handler-irqhandle) |
| [`kernel/src/pit.rs`](../../kernel/src/pit.rs) | The timer: 100 Hz, the tick count, the uptime | [pit.md](pit.md) |
| [`kernel/src/keyboard.rs`](../../kernel/src/keyboard.rs) | PS/2 keyboard: scancodes into a lock-free ring buffer, the decoder | [keyboard.md](keyboard.md) |
| [`kernel/src/ring.rs`](../../kernel/src/ring.rs) | `RingBuffer<N>`: lock-free queue from an interrupt handler to the idle loop | [keyboard.md](keyboard.md#the-ring-buffer) |
| [`kernel/src/input.rs`](../../kernel/src/input.rs) | `Key`; `SerialDecoder`: terminal bytes to keys | [command-line.md](command-line.md#keys-from-com1) |
| [`kernel/src/command_line.rs`](../../kernel/src/command_line.rs) | The prompt, the line editor, the command table | [command-line.md](command-line.md) |
| [`kernel/src/power.rs`](../../kernel/src/power.rs) | `reboot` (8042 reset line, triple-fault fallback), `halt` | [command-line.md](command-line.md#reboot-and-halt-powerrs) |
| [`kernel/src/multiboot.rs`](../../kernel/src/multiboot.rs) | The Multiboot information: memory map, reserved ranges, modules | [multiboot.md](multiboot.md) |
| [`kernel/src/frames.rs`](../../kernel/src/frames.rs) | The frame allocator: 4 KiB frames from a bitmap, `alloc`/`free`, the `mem` report | [frames.md](frames.md) |
| [`kernel/src/paging.rs`](../../kernel/src/paging.rs) | Paging: the kernel page directory, the direct map, read-only code, the guard page, `map`/`unmap`/`translate` | [paging.md](paging.md) |
| [`kernel/src/heap.rs`](../../kernel/src/heap.rs), [`heap/free_list.rs`](../../kernel/src/heap/free_list.rs), [`heap/bump.rs`](../../kernel/src/heap/bump.rs) | The kernel heap: the window at 0xF0000000, the global allocator, growth; the free list; the bump allocator (tests only) | [heap.md](heap.md) |
| [`kernel/src/tasks.rs`](../../kernel/src/tasks.rs) | Kernel tasks: the table, `switch_stacks`, `task_entry`, spawn/yield/exit, the round-robin scheduler, `try_visit` | [tasks.md](tasks.md) |
| [`kernel/src/view.rs`](../../kernel/src/view.rs) | The process view: Ctrl+T, `ps`, the `TASK_VIEW` table the visualiser reads | [view.md](view.md) |
| [`kernel/src/ata.rs`](../../kernel/src/ata.rs) | The ATA disk driver: the primary master, PIO, polling; `init` (IDENTIFY), `read` and `write` a sector, `flush` | [ata.md](ata.md) |
| [`kernel/src/ext2.rs`](../../kernel/src/ext2.rs) | The ext2 file system: superblock, inodes, block pointers, directories, `lookup`, `getdents` records, `struct stat`; from step 17 writing: allocation, `write_at`, `truncate`, `create`, `mkdir`, `rmdir`, `unlink`, the `FS` sleep lock | [ext2.md](ext2.md) |
| [`kernel/src/terminal.rs`](../../kernel/src/terminal.rs) | Keys for user programs (fd 0): the input ring, the foreground program, the blocking `read` | [terminal.md](terminal.md) |
| [`kernel/src/user.rs`](../../kernel/src/user.rs) | User programs: load from the disk, enter ring 3 (`iret`), exit, kill on an exception, free; `check_range`; `run` | [user-mode.md](user-mode.md) |
| [`kernel/src/syscall.rs`](../../kernel/src/syscall.rs) | `int 0x80`: `exit`, `write`, `read`, `open`, `close`, `exec`, `wait`, `interrupt_mode`, `chdir`, `getcwd`, `getdents`, `stat`, `fstat`, `lseek` | [syscalls.md](syscalls.md) |
| [`kernel/src/process.rs`](../../kernel/src/process.rs) | Processes: the table, fds, the cwd, spawn, exit and zombies, `wait`, `seek` | [process.md](process.md) |
| [`kernel/src/path.rs`](../../kernel/src/path.rs) | Path text: `join` a path to the cwd, normalized | [path.md](path.md) |
| [`kernel/src/elf.rs`](../../kernel/src/elf.rs) | Checks a user program's ELF, lists its `PT_LOAD` segments | [elf.md](elf.md) |
| [`kernel/src/port.rs`](../../kernel/src/port.rs) | `inb`/`outb`, `insw`/`outsw`: I/O port access | [ports.md](ports.md) |
| [`kernel/src/sync.rs`](../../kernel/src/sync.rs) | `SpinLock<T>` for global state; `SleepLock<T>`, whose waiters sleep (ext2); `without_interrupts`; `CpuShared<T>` for tables the CPU writes (GDT, IDT, TSS) | [spin-lock.md](spin-lock.md) |
| [`kernel/src/serial.rs`](../../kernel/src/serial.rs) | COM1 (16550 UART): sending, `serial_println!`, receiving on IRQ4 | [serial.md](serial.md) |
| [`kernel/src/vga.rs`](../../kernel/src/vga.rs) | VGA text screen: cursor, wrapping, scrolling, colours | [vga.md](vga.md) |
| [`kernel/src/rtc.rs`](../../kernel/src/rtc.rs) | CMOS real-time clock: the date and time; `now()`, the Unix time for inode times | [rtc.md](rtc.md) |
| [`kernel/src/testing.rs`](../../kernel/src/testing.rs) | Test builds only: runs every `#[test_case]`, reports through QEMU's exit code | [testing.md](testing.md) |
| [`kernel/src/console.rs`](../../kernel/src/console.rs) | `print!`/`println!` to both outputs, panic messages | [console.md](console.md) |

## Topics

| Doc | Covers | Step |
|-----|--------|------|
| [freestanding.md](freestanding.md) | A Rust binary with no OS and no C runtime: what replaces `std`, `main` and the C runtime | 1 |
| [linker-script.md](linker-script.md) | Where each part of the kernel goes in memory, and how `build.rs` passes the script to the linker | 1 |
| [memory-map.md](memory-map.md) | The PC's physical memory below and around the kernel | 1 |
| [cargo-toml.md](cargo-toml.md) | The kernel crate's manifest | 1 |
| [boot.md](boot.md) | How the bootloader finds and starts the kernel, and the machine state `kmain` inherits | 2 |
| [ports.md](ports.md) | The x86 I/O address space, `in` and `out` | 3 |
| [spin-lock.md](spin-lock.md) | Guarding globals with a lock built from one atomic instruction | 3 |
| [serial.md](serial.md) | Programming the 16550 UART, sending, and (step 7b) receiving | 3, 7b |
| [vga.md](vga.md) | The text buffer at 0xB8000, attributes, scrolling | 3 |
| [console.md](console.md) | The print macros and how panics are reported without deadlocking | 3 |
| [rtc.md](rtc.md) | Reading the date and time from the CMOS clock chip | 3 (extra) |
| [gdt.md](gdt.md) | Segment selectors and descriptors, a flat model, loading the GDT and reloading CS | 5 |
| [tss.md](tss.md) | Task State Segments: the layout, the main TSS, the double-fault task, the busy bit | 6 |
| [interrupts.md](interrupts.md) | CPU exceptions and hardware interrupts: the IDT, gates, stubs, the frame, the double fault, the PICs, the idle loop | 6, 7 |
| [pit.md](pit.md) | The 8253/8254 timer: divisor, mode 2, ticks and uptime | 7 |
| [keyboard.md](keyboard.md) | The PS/2 keyboard: scancode set 1, the ring buffer, the decoder | 7 |
| [command-line.md](command-line.md) | The kernel command line: keys from both inputs, the editor, the commands, reboot and halt | 7b |
| [multiboot.md](multiboot.md) | Reading the Multiboot information: flags, the memory map, what must stay reserved | 8 |
| [frames.md](frames.md) | The physical frame allocator: two bitmaps, "used wins", lowest first | 8 |
| [paging.md](paging.md) | Paging and the higher half: low and high half, two-level tables, the boot stub, the direct map, page faults | 9 |
| [heap.md](heap.md) | The kernel heap: the window, the free list (first fit, split, coalesce), growth, the bump allocator, interrupts off while locked | 10 |
| [tasks.md](tasks.md) | Kernel tasks: the context switch, a new task's first frame, the scheduler, stacks with guards, locks and tasks | 11 |
| [user-mode.md](user-mode.md) | Privilege rings, the U/S bit, entering ring 3 with `iret`, `esp0`, syscalls and the pointer check, killing a faulting program | 12 |
| [elf.md](elf.md) | The minimal ELF loader: checks and loading | 12 |
| [ext2.md](ext2.md) | The ext2 file system: the disk layout, superblock checks, inodes, block pointers, dirents, paths | 15 |
| [ata.md](ata.md) | The ATA disk driver: registers, IDENTIFY, reading a sector by PIO, errors | 13f |
| [testing.md](testing.md) | `cargo test`: kernel tests inside QEMU, pass or fail through the exit code | 4 |
