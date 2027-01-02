# User mode and syscalls

Step 12. A user program runs in ring 3: it cannot touch kernel memory, cannot run privileged
instructions, and asks the kernel for services with `int 0x80`. A bad program dies alone; the
kernel goes on. Code: [`user.rs`](../../kernel/src/user.rs), [`syscall.rs`](../../kernel/src/syscall.rs),
[`elf.rs`](../../kernel/src/elf.rs) ([elf.md](elf.md)); the programs are the
[`user/` crate](../user/README.md).

## Privilege rings

The x86 has four privilege levels, rings 0 (most) to 3 (least). This OS uses two: ring 0 for the
kernel, ring 3 for user programs (rings 1 and 2 stay unused, as in most OSes).

| Name | What it is |
|------|------------|
| CPL | Current privilege level: the low two bits of CS. Ring 0 while the kernel runs, 3 in a program |
| DPL | Descriptor privilege level: in each GDT and IDT entry. A segment or gate with DPL 0 is out of reach of ring 3 |
| RPL | Requested privilege level: the low two bits of a selector (`0x1B` = GDT entry 3, RPL 3) |

What ring 3 may not do (each is a #GP, or a #PF for memory):

| Forbidden | Why it faults |
|-----------|---------------|
| `cli`, `sti`, `hlt`, `lgdt`, `mov cr3`, … | Privileged instructions: CPL must be 0 (`cli`/`sti` need CPL ≤ IOPL, and IOPL is 0) |
| `in`, `out` | CPL > IOPL and the TSS has no I/O permission bitmap (`iomap_base` = 104, the limit) |
| Read or write kernel memory | Kernel pages have U/S = 0 ([paging.md](paging.md)): a #PF with the "user" bit |
| `int 3`, `int 0x21`, … | Their gates have DPL 0: only 0x80 has DPL 3 |
| Load a kernel segment | DPL 0 data segment: #GP |

The GDT's user segments (step 5, [gdt.md](gdt.md)) are flat like the kernel's, DPL 3:
`USER_CODE` = 0x1B, `USER_DATA` = 0x23. Paging, not segmentation, keeps the kernel safe.

## The U/S bit

Every page directory and page table entry has a U/S bit. Ring 3 may touch a page only if both its
PDE and its PTE have it. The kernel's pages never do; user pages always do. Writes also need R/W
in both. The 486 checks this on every access, reads included.

## Memory: a page directory per program

| Range | What |
|-------|------|
| 0x00400000–0x007FFFFF | The program: its ELF `PT_LOAD` segments, U/S = 1, writable only where the ELF says (`.data`, `.bss`) |
| 0xBFFFF000–0xBFFFFFFF | The user stack: one page (4 KiB, less the command line at its top), writable; it does not grow, and an overflow is a #PF kill. ESP starts at 0xBFFFFFFC, so at `_start` ESP + 4 is 16-aligned, as after a `call` |
| 0xC0000000 up | The kernel, U/S = 0 |

Each program gets a page directory of its own (step 13, `paging::new_directory`): the kernel
half (PDEs 768–1023) copied from the kernel PD, the user half empty. Every kernel-half page table
exists before the first program (the direct map, the heap and task-stack windows), and `map` adds
none there later (`MapError::NoTable`), so the copies never go stale. All programs use the same
addresses, each in its own PD, so several run at once (`run` twice, or the kernel test
`two_programs_run_at_once` with `ownmem`).

```mermaid
flowchart LR
    pd1["PD of hello"] -->|"PDE 1 (0x00400000)"| pt1["PT: hello's pages"]
    pd1 -->|"PDE 767 (stack)"| st1["PT: hello's stack"]
    pd2["PD of ownmem"] -->|"PDE 1"| pt2["PT: ownmem's pages"]
    pd2 -->|"PDE 767"| st2["PT: ownmem's stack"]
    pd1 -->|"PDEs 768-1023"| k["the kernel's PTs (shared)"]
    pd2 -->|"PDEs 768-1023"| k
    kpd["kernel PD (task 0, kernel tasks)"] -->|"PDEs 768-1023"| k
```

| When | What |
|------|------|
| `run` | `new_directory`, then `tasks::spawn_in(…, directory)`; if the spawn fails, the PD is freed again |
| A switch | `schedule` loads the new task's CR3 (and `MAIN.cr3`, [tss.md](tss.md)) when it differs; kernel tasks share the kernel PD, so switching between them reloads nothing |
| Loading | `map` below 0xC0000000 works in the current PD and adds a user PT (U/S and R/W in the PDE; the PTE decides) |
| The end (`finish`, in the program's own task) | Every user page unmapped and freed, then the user PTs (`free_user_tables`, which reloads CR3) |
| The reap (`schedule`, on another task) | The PD frame freed: until the switch away CR3 still points to it |

A program costs its pages, two PTs and its PD; the frame count is the same again once it is
reaped.

## Running a program

```mermaid
flowchart TD
    run["command `run hello`"] --> spawn["tasks::spawn(name, user_entry, index)"]
    spawn --> entry["user_entry (ring 0, the task's kernel stack):<br/>ELF segments from 0x00400000, stack page at 0xBFFFF000"]
    entry --> iret["enter_user: DS ES FS GS = 0x23, registers zeroed,<br/>iret to 0x1B:entry, SS:ESP = 0x23:0xBFFFFFFC, IF = 1"]
    iret --> prog["program (ring 3)"]
    prog -->|"int 0x80"| sys["syscall::dispatch on the task's kernel stack"]
    sys -->|"write"| prog
    sys -->|"exit"| done["free the user pages, print, tasks::exit"]
    prog -->|"#GP, #PF, …"| kill["user::kill"] --> done
```

| Part | How |
|------|-----|
| Task | An ordinary kernel task; its name is the last component of the program's path, at most 16 bytes (`ps` shows it) |
| Loading | `user_entry` reads the program's first page from the disk and checks its headers again (`process::headers`, [elf.md](elf.md)), maps fresh zeroed frames and reads each segment's bytes from the disk straight into them through the direct map (CR0.WP: the kernel cannot write a read-only page itself; [ext2.md](ext2.md)). A disk error: `run: NAME: disk error: …`, exit status −EIO. Ctrl+C during the load waits until the program is in ring 3 |
| `enter_user` | Pushes SS, ESP, EFLAGS (0x202), CS, EIP and runs `iret`. The CS it pops has RPL 3, so the CPU drops to ring 3 and also pops SS:ESP. General registers are zeroed first, so no kernel address leaks |
| Never returns | An interrupt from ring 3 starts at `esp0`, the top of this kernel stack, and overwrites what `user_entry` and `task_entry` left there |
| Arguments | `user_entry` copies the command line (kept in the process entry, [process.md](process.md)) to the top of the user stack, 16-aligned, and below it `_start`'s cdecl arguments: a return address 0, the line's address, its length. ESP + 4 is 16-aligned at `_start`, as after a `call`; the registers stay zeroed |
| The end | `finish` frees the pages, then with interrupts off until the switch away: records the exit, tells the process table (a zombie for its parent, or gone; [process.md](process.md)), gives the terminal back. Nobody sees the end while the task is still Ready. `NAME exited (CODE)` is printed only for a program without a parent; a parent learns it from `wait` |
| A program that never ends | Ctrl+C ends the foreground program and what it started (below); a program that is not in the foreground and never ends (an orphan whose parent ended on its own, such as `parent nowait spin`) runs until reboot: there is no `kill` command yet. So does a foreground program in mode Byte (below) that never reads fd 0: Ctrl+C only puts 0x03 in the ring, and the command line does not have the keys. Other programs and the command line go on meanwhile |

## Entering the kernel from ring 3

| Step | What happens |
|------|--------------|
| 1 | The CPU loads SS:ESP from `ss0:esp0` of the TSS: the task's kernel stack top. `tasks::schedule` sets `esp0` before every switch ([tss.md](tss.md), [tasks.md](tasks.md)) |
| 2 | It pushes the user SS and ESP, then EFLAGS, CS, EIP (and an error code for some exceptions) |
| 3 | The stub and `interrupt_common` save the registers and DS, ES, FS, GS, and load the kernel's ([interrupts.md](interrupts.md)) |
| 4 | `Frame::from_user()` (CS & 3 == 3) tells the handler where it came from; `Frame::esp()` reads the user ESP from the 32-bit value after EFLAGS |

An interrupt or trap gate clears TF and NT on entry, so a program that sets NT with `popfd` cannot
turn the kernel's `iret` into a task switch.

## Syscalls

`int 0x80` goes through a trap gate with DPL 3 (type 0xEF): ring 3 may use it, and interrupts stay
on, so a syscall runs as kernel code of the calling task and can be preempted.

EAX holds the number, EBX, ECX, EDX the arguments, and EAX the result (≥ 0, or −errno). The eight
syscalls (`exit`, `write`, `read`, `open`, `close`, `exec`, `wait`, `chdir`, `getcwd`, `getdents`, `stat`, `fstat`, `lseek`, …), their errors and
the pointer check are in [syscalls.md](syscalls.md).

## Killing a faulting program

Order in `interrupt_handler`:

| Vectors | Go to |
|---------|-------|
| 32–47 | `irq::handle` |
| 0x80 | `syscall::dispatch` |
| Anything else from ring 3, except NMI | `user::kill` |
| The rest (ring 0) | The ring 0 path: nested check, test hook, panic |

`user::kill` reads CR2 first (for a #PF), then turns interrupts on, prints
`NAME killed: CPU exception #GP general protection (13), error code 0x0` and the registers, frees
the user pages and calls `tasks::exit` from inside the handler. The frame lies on the task's
kernel stack, which a later `schedule` reaps.

**Rule:** a handler for an exception from ring 3 turns interrupts on before it prints or frees.
The frame is from CPL 3, so no IRQ is in service and nothing is nested; but another task may have
been preempted while holding the console lock, and must get to run.

A #DB from ring 3 (the program set TF) kills it too. NMI is never a program's fault: it takes the
ring 0 path. A double fault goes to its task gate as before and stops the machine.

## Ctrl+C

Step 13. Ctrl+C (the keyboard, or byte 0x03 over COM1) while a program is in the foreground ends a
program; the byte does not reach it. Step 14: a process can ask for the byte instead (mode Byte,
below), as the shell does.

| Step | What |
|------|------|
| Target | `process::interrupt(foreground)` follows the `wait` chain: while a process is blocked in `wait` for a child, go to the child. The last one is asked to end, and with it every running process it started (children, theirs, …), so a child it did not wait for cannot run on as an orphan nothing can stop. So `parent spin` + Ctrl+C ends `spin`, and `parent` gets "killed" from `wait` and goes on; `parent nowait spin` killed before it exits ends both ([process.md](process.md)) |
| Mode Byte (step 14) | If the target called `interrupt_mode(1)` it is not ended itself. With no running child it is at its prompt: the byte 0x03 goes into the key ring (`terminal::push_byte`; dropped if the ring is full) and nothing else happens. With a running child it is between `exec` and `wait`: its running descendants are ended, no byte. The mode counts only for the target: a mode Byte descendant is ended like the rest. A new process starts in mode 0 (Kill) ([shell.md](../user/shell.md#ctrlc)) |
| Ask | For each of them, `tasks::request_kill(pid)` sets the task's `kill_requested` flag and, if it is Blocked, makes it Ready: its `wait_until` returns `false`, and `read` or `wait` returns −EINTR ([tasks.md](tasks.md#blocking-step-13)) |
| End | In its own task, only on the way back to ring 3: `interrupt_handler`, after an IRQ or a syscall, sees `from_user()` and the flag and calls `user::kill_by_request`. It turns interrupts on (they are off after an IRQ; the EOI was already sent), prints `NAME killed: Ctrl+C` and ends the program with status killed, number 0 |

| Why there | |
|-----------|-|
| No kernel lock is held on the way back to ring 3 | Ending a task anywhere else could leave a lock taken |
| The process's own task frees its pages | The rule that keeps the syscall pointer check safe ([syscalls.md](syscalls.md#user-pointers)) |
| The timer interrupt returns to ring 3 every 10 ms | A program that loops without a syscall (`spin`) still ends within a tick |

## The test programs

| Program | Does | Ends |
|---------|------|------|
| `hello` | `write("hello from ring 3\n")`, returns the result | `hello exited (18)` |
| `badptr` | `write` from 0xC0100000 (kernel memory), 16 bytes | `badptr exited (-14)`, nothing printed |
| `cli` | `cli` | `killed: … #GP general protection (13)` |
| `port` | `in al, 0x60` | `killed: … #GP general protection (13)` |
| `kmem` | Reads a byte at 0xC0100000 | `killed: … #PF page fault (14), error code 0x5, address 0xc0100000 (read, protection, user)` |
| `readkey` | `read(0, buf, 1)`, exits with the byte | Blocks until a key; `readkey exited (120)` after `x` |
| `cat PATH` | Opens PATH (from the cwd if relative), reads it in 64-byte pieces, writes it to fd 1 | `cat exited (0)`; 1 with a message if PATH cannot be opened |
| `ls [DIR]` | `open(DIR, O_DIRECTORY)` (default `.`, the cwd), `getdents` into a static 1 KiB buffer until 0, one name per line without `.` and `..` | `ls exited (3)` for `/`, 21 for `/bin`: the entry count; −20 (ENOTDIR) for a file |
| `stat PATH…` | `stat` for each path: `PATH: inode N, TYPE, SIZE bytes, links N, mode 0755, uid 0, gid 0` | `stat exited (0)`; the last negative error if a path fails |
| `fstest` | The step 16 calls no other program makes: `lseek` (all three whence, errors, −ESPIPE), flags (an unknown bit −EINVAL, `/bin` for writing −EISDIR, a missing file without `O_CREAT` −ENOENT), a directory fd (`read` −EISDIR), path errors, `fstat` against `stat`, `getdents` (too small, `d_off`, inside a record), `getcwd` (−ERANGE), `chdir` and relative paths. A failed check prints `fstest: check N failed` and sets bit N | `fstest exited (0)`: all passed |
| `wtest` | The step 17 writing calls, in `/wt`: create, write, holes, `O_APPEND`, `O_TRUNC`, `O_EXCL`, −EBADF, −EISDIR, `mkdir`/`rmdir`, unlink of an open file, a 280 KiB file ([files.md](../user/files.md#wtest)). A failed check sets bit N | `wtest exited (0)`: all passed |
| `mkdir`, `rm`, `rmdir`, `touch`, `put`, `cp` | The file programs ([files.md](../user/files.md)) | 0, or the negative error |
| `spin` | Prints `spin: spinning until Ctrl+C`, then `loop {}` without a syscall | Only Ctrl+C ends it: `spin killed: Ctrl+C` |
| `parent [NAME …]` | `exec(NAME, default hello)`, `wait`; first checks `wait(0)` gives −ECHILD. `parent nowait NAME` exits at once | `parent exited (118)`: 100 + hello's 18; 200 + the exception if the child was killed |
| `sh` | The shell (steps 14, 16): `cd`, `pwd`, programs | `exit [CODE]` ([shell.md](../user/shell.md)) |
| `ownmem` | Counts its starts in a static, spins about 0.3 s, exits with the count | `ownmem exited (1)`; two at once: both 1 (each in its own PD) |

Kernel tests in `user.rs` run each and check the exit (`user::exit_of(id)`, the last 8 kept), that
the pages are unmapped, that the free frame count is back once the task is reaped (pages, PTs, PD,
stack), and that FS and GS are the kernel's after. From
outside: [test-user.md](../toolchain/test-user.md).
