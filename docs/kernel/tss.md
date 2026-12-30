# Task State Segments: `tss.rs`

A Task State Segment (TSS) is a 104-byte block in memory that the CPU itself reads and writes.
[`kernel/src/tss.rs`](../../kernel/src/tss.rs) defines two (step 6).

## What the CPU uses a TSS for

| Use | When | This kernel |
|-----|------|-------------|
| Stack switch | An interrupt or exception arrives while ring 3 runs: the CPU loads the ring 0 stack from `SS0:ESP0` of the current TSS | Step 12 ([user-mode.md](user-mode.md)): `SS0` = 0x10; `ESP0` = the running task's kernel stack top, written by `tasks::schedule` (`tss::set_esp0`) before every switch, with interrupts off ([tasks.md](tasks.md)). Task 0's is the boot stack top |
| Hardware task switch | A task gate, or a far `jmp`/`call` to a TSS selector: the CPU saves every register into the current TSS and loads every register from the other | Only for the double fault |
| I/O permissions | Ring 3 `in`/`out` are checked against a bitmap at `iomap_base` | No bitmap (`iomap_base` = 104, beyond the limit): ring 3 gets no ports |

Linux and most OSs switch tasks in software (step 11 here too) and keep one TSS per CPU only for
`ESP0`. The double-fault task is the one place a hardware switch earns its keep: it is the only
way to get a known-good stack when the current one is broken.

## The layout (32-bit)

| Offset | Field | Offset | Field |
|--------|-------|--------|-------|
| 0 | back link (selector) | 56 | ESP |
| 4 | ESP0 | 60 | EBP |
| 8 | SS0 | 64 | ESI |
| 12, 16 | ESP1, SS1 | 68 | EDI |
| 20, 24 | ESP2, SS2 | 72 | ES |
| 28 | CR3 | 76 | CS |
| 32 | EIP | 80 | SS |
| 36 | EFLAGS | 84 | DS |
| 40 | EAX | 88 | FS |
| 44 | ECX | 92 | GS |
| 48 | EDX | 96 | LDT selector (0: none) |
| 52 | EBX | 100 | trap flag (16 bits), I/O map base (16 bits) |

Selectors are 16 bits, each followed by 16 reserved bits. A compile-time check keeps the struct at
104 bytes.

## The two TSSs

| | Main (`MAIN`, selector 0x28) | Double fault (`DOUBLE_FAULT`, 0x30) |
|---|---|---|
| Loaded how | `ltr 0x28` in `gdt::init`: the task register names it | Never loaded directly: IDT vector 8 is a task gate to it |
| Holds | The state of the interrupted code after a double fault (EIP, ESP, all registers) | The double-fault task: EIP = `double_fault_entry`, ESP = top of its own 16 KiB stack, CS 0x08, the data selectors 0x10, EFLAGS 0x2 (IF off), CR3, LDT 0 |
| Filled | `SS0` = 0x10; CR3 | In `tss::init`, at run time: EIP, ESP and CR3 are addresses, which Rust cannot turn into integers at compile time |

## A double fault, step by step

```mermaid
sequenceDiagram
    participant M as main task (kernel code)
    participant CPU
    participant D as double-fault task
    M->>CPU: div by 0, and the #DE gate is not present
    CPU->>CPU: #NP while delivering #DE: double fault, vector 8 = task gate 0x30
    CPU->>CPU: save every register into the main TSS (TR = 0x28)
    CPU->>D: load the #DF TSS: ESP = its own stack, EIP = double_fault_entry<br/>back link = 0x28, NT = 1, busy bit set
    D->>D: double_fault_task: read EIP/ESP from the main TSS, panic
    Note over D: in a test only: change the saved EIP, iretd
    D->>CPU: iretd with NT = 1
    CPU->>M: save this task into the #DF TSS, clear its busy bit, reload the main task
```

## The busy bit, and why the GDT must stay writable

A TSS descriptor's type is 0x9 (available 32-bit TSS) or 0xB (busy). The CPU sets the busy bit
itself: on `ltr`, and when it switches into a task. It refuses to switch into a busy task, so a
double fault inside the double-fault task is a triple fault. `iret` back clears it.

So the CPU writes the GDT. At step 9 the GDT must be on a writable page, whatever the rest of the
kernel's read-only data does.

## CR3 in both TSSs (step 9)

A hardware task switch loads CR3 from the TSS it switches *to*, and never saves CR3 into the one it
leaves. Both directions matter:

| Switch | CR3 loaded from |
|--------|-----------------|
| #DF: main → double-fault task | `DOUBLE_FAULT.cr3` |
| The test hook's `iretd`: double-fault task → main | `MAIN.cr3` |

`tss::init` writes the boot page directory into both; `paging::init` calls `tss::set_cr3` with the
kernel's own. Left at 0, the return would load a page directory at address 0 and triple fault.
Every CR3 change must update the main TSS too: since step 13 each process has its own page
directory, and `tasks::schedule` writes the new task's PD with `tss::set_main_cr3` when it loads
CR3. The double-fault TSS keeps the kernel PD: its handler uses only the kernel half, which every
PD has. The GDT stays writable (its
`CpuShared` static is in `.bss`), so the CPU can set the busy bit; a paging test checks its page.

## Checks

`cargo test` ([testing.md](testing.md)): the task register is 0x28 (`str`); both descriptors point at
their TSS with limit 103, the main one busy, the other available; the #DF task's entry, stack and
selectors; no I/O bitmap; and the double fault itself, twice ([interrupts.md](interrupts.md#testing-exceptions)).
