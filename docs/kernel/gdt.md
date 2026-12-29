# Segments and the GDT: `gdt.rs`

[`kernel/src/gdt.rs`](../../kernel/src/gdt.rs) gives the kernel its own Global Descriptor Table
(GDT) and loads every segment register from it (step 5).

## Why the kernel needs one

In protected mode a segment register (CS, DS, ES, FS, GS, SS) does not hold an address. It holds a
*selector*: an index into the GDT. On each load the CPU reads that descriptor and caches its base,
limit and privilege level in a hidden part of the register.

The Multiboot loader leaves flat segments loaded, but from **its own** GDT, in memory the kernel
does not own (QEMU's is at 0xCA2B8, inside its loader ROM). Any later segment load would read that
table: an interrupt (step 6), a return to ring 3 (step 12). Step 6 also needs TSS descriptors, and
step 12 needs ring 3 segments. Both live in the GDT.

## A flat model

Every segment has base 0 and limit 4 GiB, so an address means the same in every segment, and
segmentation adds nothing to it. Segments only carry the ring: 0 for the kernel, 3 for user
programs. Paging (step 9) does the real memory protection. Linux does the same.

## The table

| Index | Selector | Descriptor | Access byte | Used from |
|-------|----------|------------|-------------|-----------|
| 0 | 0x00 | Null. Required; loading it is allowed, using it faults | — | — |
| 1 | 0x08 | Kernel code: ring 0, execute and read | 0x9B | now: CS |
| 2 | 0x10 | Kernel data: ring 0, read and write | 0x93 | now: DS, ES, FS, GS, SS |
| 3 | 0x1B | User code: ring 3 | 0xFB | step 12: CS of a user program (`iret` in `user::enter_user`) |
| 4 | 0x23 | User data: ring 3 | 0xF3 | step 12: its DS, ES, FS, GS, SS ([user-mode.md](user-mode.md)) |
| 5 | 0x28 | Main TSS: base `tss::MAIN`, limit 103, byte granularity | 0x89 (0x8B once busy) | step 6: `ltr` |
| 6 | 0x30 | Double-fault TSS: base `tss::DOUBLE_FAULT`, limit 103 | 0x89 | step 6: IDT vector 8's task gate ([tss.md](tss.md)) |

All four segments use flags 0xC (limit in 4 KiB pages, 32-bit) and limit 0xFFFFF: 0x100000 pages
of 4 KiB, which is 4 GiB.

### Selectors

```text
 15                 3   2   1  0
 ┌───────────────────┬────┬──────┐
 │ index             │ TI │ RPL  │     0x1B = index 3, TI 0 (GDT), RPL 3
 └───────────────────┴────┴──────┘
```

| Field | Meaning |
|-------|---------|
| Index | Entry number in the table. Entries are 8 bytes, so selector = index × 8 + the low bits |
| TI | Table indicator: 0 = GDT, 1 = LDT (never used here) |
| RPL | Requested privilege level. The user selectors carry 3, so ring 3 code can load them |

### Descriptors

```text
 63       56 55  52 51    48 47     40 39        16 15        0
 ┌──────────┬──────┬────────┬─────────┬────────────┬───────────┐
 │base 31:24│flags │lim 19:16│ access │ base 23:0  │ lim 15:0  │
 └──────────┴──────┴────────┴─────────┴────────────┴───────────┘
 access: P | DPL (2 bits) | S | type (4 bits)     flags: G | D/B | L | AVL
```

Base and limit are split into pieces because the 386 extended the 286's 6-byte descriptor without
moving the old fields. `descriptor(base, limit, access, flags)` packs them at compile time.

| Access bit | Set to | Meaning |
|------------|--------|---------|
| P | 1 | Present |
| DPL | 0 or 3 | The ring the segment belongs to |
| S | 1 | Code or data (0 would be a system descriptor such as a TSS) |
| Executable | 1 for code | Code or data segment |
| Readable / writable | 1 | Code: may be read. Data: may be written |
| Accessed | 1 | Set **in advance**, so the CPU need not write it into the table on the first load. The CPU still writes the table for the TSS busy bit ([tss.md](tss.md#the-busy-bit-and-why-the-gdt-must-stay-writable)), so at step 9 the GDT must stay on a writable page |

## Loading it

```mermaid
sequenceDiagram
    participant K as kmain
    participant CPU
    K->>CPU: lgdt [pointer]   (limit 55, base = &GDT)
    Note over CPU: the GDTR points at our table;<br/>the hidden parts of the segment registers<br/>still hold the loader's values
    K->>CPU: ljmp 0x08, next instruction
    Note over CPU: CS reloaded from GDT[1]
    K->>CPU: mov ds/es/fs/gs/ss, 0x10
    Note over CPU: every register now comes from our table
```

| Step | Why |
|------|-----|
| `tss::init`, then slots 5 and 6 | The TSSs and their descriptors are filled first (step 6) |
| `lgdt` | Loads the GDTR: the table's linear address and its size minus one. Nothing is reloaded yet |
| Far jump `ljmp $0x08, $2f` | CS can only be loaded by a far jump, call or return, or by an interrupt. A far jump to the next instruction needs no stack. It is written in AT&T syntax, because LLVM's Intel syntax has no form for a far jump to a label |
| `mov` to DS, ES, FS, GS, SS | Data and stack segments are plain moves. FS and GS get the kernel data selector too, so they behave like DS; nothing uses them |
| Interrupts off | Multiboot leaves IF = 0, and `_start` clears EFLAGS. Nothing can run between the loads |
| `ltr 0x28` | Loads the task register with the main TSS; the CPU marks its descriptor busy |

`kmain` calls `gdt::init()` right after the console is set up, before the tests in a test build,
and then writes `GDT loaded: CS=0x08 DS=0x10` to COM1 only, so the screen rows stay as they were.

`gdt::current()` reads the six registers and the GDTR (`sgdt`), for the tests and, later, the
kernel command line (step 7b).

## Checks

| Check | Where |
|-------|-------|
| CS = 0x08; DS, ES, FS, GS, SS = 0x10 | Kernel test, and [`test_boot.py`](../toolchain/test-boot.md) at `boot_done` |
| GDTR base = `&GDT`, limit 55 | Kernel test (`sgdt`), and `test_boot.py` through QEMU's `info registers` |
| The four descriptors pack to 0x00CF9B000000FFFF, 0x00CF93000000FFFF, 0x00CFFB000000FFFF, 0x00CFF3000000FFFF | Kernel test |
| `descriptor` splits base and limit into the right bits | Kernel test with an uneven base and limit |
| The TSS descriptors point at the two TSSs, limit 103; the main one busy after `ltr` | Kernel test |

QEMU's loader happens to use the same selector numbers (CS 0x08, DS 0x10), so the selectors alone
cannot show the switch. The GDTR does: `test_boot.py` prints the loader's (0xCA2B8, limit 0x27)
and ours (limit 0x37). QEMU's `info registers` also shows the difference in the code descriptor:
`00cf9a00` from the loader (accessed bit clear), `00cf9b00` from ours.

## Limits

| Limit | Effect |
|-------|--------|
| The table is written at run time | A TSS descriptor holds the address of a static, which Rust cannot turn into an integer at compile time. So the table is a `CpuShared` static (in `.data`), and `init` writes slots 5 and 6 before `lgdt`, then loads the task register (`ltr 0x28`) |
