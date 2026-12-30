# Paging and the higher half: `paging.rs`

From step 9 every address the CPU uses is **virtual**: the page tables translate it to a physical
one. [`kernel/src/paging.rs`](../../kernel/src/paging.rs) builds the kernel's page tables; the boot
stub in [`boot.rs`](../../kernel/src/boot.rs) turns paging on.

| Abbreviation | Meaning |
|--------------|---------|
| PD / PT | Page directory / page table: 1024 entries of 4 bytes each, one 4 KiB frame |
| PDE / PTE | An entry in either: a frame address plus flag bits |
| CR0.PG / CR0.WP | Paging on / ring 0 also honours read-only pages |
| CR2 | The address of the last page fault |
| CR3 | The physical address of the current PD |
| TLB | The CPU's cache of translations |
| #PF / #DF | Page fault (14) / double fault (8) |

## Low half and high half

The 4 GiB of virtual addresses are split at 0xC0000000:

| Half | Range | Who | Flag |
|------|-------|-----|------|
| Low (user space) | 0x00000000 – 0xBFFFFFFF, 3 GiB | Per process, in its own page directory (step 13): the program from 0x00400000, its stack page at 0xBFFFF000; the rest is a #PF ([user-mode.md](user-mode.md)). Empty in the kernel PD | U/S = 1 |
| High (kernel space, the higher half) | 0xC0000000 – 0xFFFFFFFF, 1 GiB | The kernel, the same in every address space | U/S = 0: ring 0 only |

So on a system call or an interrupt the kernel is already mapped, whichever program runs. Linux
on 32-bit x86 splits the same way.

Both halves are virtual. Physical addresses still exist, but only as numbers the kernel keeps:
frames from [`frames::alloc`](frames.md), the frame inside a PTE, CR3, the Multiboot data. To touch
one, the kernel adds 0xC0000000 (`phys_to_virt`).

## Two levels

```
 virtual address  ┌──────────┬──────────┬─────────────┐
                  │ 31 .. 22 │ 21 .. 12 │  11 .. 0    │
                  │ PD index │ PT index │  offset     │
                  └────┬─────┴────┬─────┴──────┬──────┘
 CR3 ─► PD [1024] ─────┘          │            │
          PDE ─► PT [1024] ───────┘            │
                   PTE ─► frame (4 KiB) ───────┘ + offset = physical address
```

| PTE / PDE bit | Name | Meaning |
|---------------|------|---------|
| 0 | P | Present; clear: any access is a #PF |
| 1 | R/W | Writable; with CR0.WP, ring 0 too must respect a clear bit |
| 2 | U/S | User: ring 3 may access (step 12) |
| 5, 6 | A, D | Accessed, dirty: set by the CPU |
| 12–31 | | The frame's physical address |

The 486 has only 4 KiB pages (4 MiB pages came with the Pentium), so 4 MiB of address space takes
one PT.

## Turning paging on: the boot stub

The loader jumps to `_start` with paging off. Everything but `.multiboot` and `.boot` is linked at
0xC0000000 + its load address ([linker-script.md](linker-script.md)), so the stub runs at its
physical address and must make the high addresses work before it can use them:

| Step | Instructions | Why |
|------|--------------|-----|
| 1 | Fill `boot_page_table`: entry i = (i × 4096) \| P \| R/W | Maps physical 0–4 MiB: the kernel (~1.5 MiB), VGA, the Multiboot data |
| 2 | `boot_page_directory`: PDE 0 and PDE 768 → that table | The same 4 MiB at 0 (the next instruction, at 0x1000xx, must still be mapped once paging is on) and at 0xC0000000 |
| 3 | CR3 = the PD; CR0 \|= PG \| WP | Paging on |
| 4 | `mov ecx, offset _start_high; jmp ecx` | An absolute jump to the high copy. A relative `jmp` would stay low |
| 5 | `_start_high`: ESP = `boot_stack_top`, clear EFLAGS, call `kmain` | As before step 9, now at 0xC01xxxxx |

Symbols of the high sections are virtual, so the stub subtracts 0xC0000000 from each (`offset
boot_page_table - 0xC0000000`). The two tables live in `.bss` (8 KiB), which the loader zeroes.

## The kernel's page directory: `paging::init`

`kmain` calls it after `frames::init` (which reads the Multiboot data through the boot mapping),
before the tests:

| Part | Mapping |
|------|---------|
| Direct map | Physical 0 up to the end of the highest available frame (every type in between, so VGA at 0xB8000 too, which has no memory map entry under QEMU), at 0xC0000000 + physical. At most 768 MiB, so 0xF0000000 and up stays free for the heap and stacks; `frames` never hands out RAM above that |
| Kernel image | Inside the direct map, at its linked address: one mapping only |
| `.text`, `.rodata` | Read-only (`__text_start` .. `__rodata_end`, page aligned, checked by `linker.ld`) |
| Guard page | `__guard_page`, the page right below the boot stack: not present |
| Low half | Nothing: the boot stub's identity mapping is gone |

The PD and PTs come from `frames` (lowest first, so just above the kernel) and are filled through
the boot mapping, so each must lie below 4 MiB (asserted). 32 MiB of RAM takes 1 PD + 8 PTs; 768
MiB would take 192 PTs (768 KiB), still below 4 MiB. Then CR3 = the new PD, and `tss::set_cr3`
writes it into both TSSs ([tss.md](tss.md)). The boot PD and PT stay in `.bss`, unused.

Boot line: `paging: kernel page directory at 0x0017f000, 31 MiB mapped at 0xc0000000`.

The loops are plain `while` loops: in the debug build (opt-level 0) iterator adapters cost hundreds
of instructions per entry, and `paging::init` took 3.2 million instructions of the boot recording.
Now about 0.7 million.

## Functions

| Function | Does |
|----------|------|
| `phys_to_virt(p)`, `virt_to_phys(v)` | ± 0xC0000000: the direct map and the kernel image only |
| `translate(v)` | Walks the current PD: `Some((physical, flags))` (P, R/W, U/S) or `None` |
| `map(v, frame, flags)` | Maps one page outside the direct map. User half: in the current PD, allocating a user PT if needed. Kernel half: only where a PT exists. Errors `AlreadyMapped`, `DirectMap`, `NoTable` (kernel half, no PT), `OutOfMemory` (user half, no frame for the PT: a program's load fails instead of the kernel panicking) |
| `unmap(v)` | Removes the mapping (current PD for the user half), `invlpg` drops the TLB entry; returns the frame (not freed) |
| `reserve_tables(start, end, flags)` | Allocates the kernel-half PTs for a range now, so its PDEs never change later and the free frame count does not move when pages come and go; `unmap` keeps a PT. The heap and task stacks reserve their windows this way ([heap.md](heap.md)); a test build also reserves one PT at 0xFF000000 for the paging tests |
| `kernel_directory()` | The kernel PD: CR3 of task 0 and every kernel task |
| `new_directory()` | A process PD (step 13): PDEs 768–1023 copied from the kernel PD, the rest empty |
| `free_user_tables()` | Frees the current PD's user PTs (their pages already unmapped), clears the PDEs, reloads CR3 |
| `free_directory(pd)` | Frees a process PD; its user PTs must be gone and it must not be in CR3 |
| `load(pd)` | Loads CR3 (`tasks::schedule`) |
| `user_page(v, writable)` | Whether ring 3 may access the page: PRESENT and U/S (and R/W if `writable`) in both its PDE and its PTE. The syscall pointer check uses it |
| `direct_end()` | Physical end of the direct map (the ELF loader checks a module lies below it) |
| `cr3()` | The current PD |

`map`, `unmap`, `reserve_tables` take the paging lock with interrupts off (`sync::without_interrupts`,
[heap.md](heap.md#locking-interrupts-off)). The heap (step 10) is the first user of `map`.

**The kernel half is shared by copying PDEs** (step 13): every process PD gets PDEs 768–1023 of
the kernel PD when it is made. That stays right only if those PDEs never change afterwards, so
every kernel-half PT is made before the first process (the direct map in `init`, the heap and
task-stack windows with `reserve_tables`) and `map` refuses to add one (`NoTable`). A page mapped
into an existing kernel PT appears in every PD at once, since they share the PT. The other way,
allocating all 256 kernel PTs up front, would cost 1 MiB.

## Page faults

The CPU puts the faulting address in CR2 and pushes an error code:

| Bit | Set | Clear |
|-----|-----|-------|
| 0 | protection (the page is present) | not present |
| 1 | write | read |
| 2 | user mode | kernel |

The panic message decodes it:
`CPU exception #PF page fault (14), error code 0x0, address 0x00100000 (read, not present, kernel)`.

A stack overflow into the guard page faults too, but the CPU cannot push the #PF frame on the same
stack: a fault while delivering a fault is a double fault, which runs on its own task and stack
([interrupts.md](interrupts.md), [tss.md](tss.md)) and is logged.

## Commands

| Command | Answer |
|---------|--------|
| `map 0xc00b8000` | `0xc00b8000 -> 0x000b8000 rw` |
| `map 0x100000` | `0x00100000 not mapped` |
| `peek ADDR` | The u32 there (any address, also not a multiple of 4); an unmapped address panics with the #PF message (on purpose: `test_paging.py` uses it) |

## Tests

| Test | Checks |
|------|--------|
| `paging_is_on_with_write_protection` | CR0.PG and CR0.WP; CR3 = the kernel PD |
| `the_kernel_runs_in_the_higher_half` | `kmain` ≥ 0xC0100000 and translates to itself − 0xC0000000 |
| `the_low_mapping_is_gone` | 0x100000 not mapped; a read faults with error code 0, CR2 = 0x100000 (the test hook) |
| `code_and_constants_are_read_only` | A `.rodata` static: no R/W; a write faults with error code 3 and changes nothing; `.text` read-only |
| `data_and_the_cpu_tables_are_writable` | A `.bss` static and the GDT's page (the CPU writes the TSS busy bit) |
| `the_direct_map_covers_ram_and_vga` | 0xC00B8000 → 0xB8000; the first and last frame; nothing past the end |
| `the_guard_page_is_not_mapped` | Not present, the stack page above it is |
| `a_mapped_page_works_until_unmapped` | At 0xFF000000, above the heap window (its PT reserved in a test build): `map`, write, read back through the direct map, `unmap`, then a read faults (`invlpg` worked) |
| `map_refuses_a_new_kernel_table` | `map` at 0xFF400000 (kernel half, no PT): `NoTable` |
| `a_user_table_without_frames_is_an_error` | Every frame taken: `map` in the user half gives `OutOfMemory` and leaves nothing mapped |
| `a_process_directory_shares_the_kernel_half` | A new PD: PDEs 0–767 empty, 768–1023 equal to the kernel PD's; freeing it gives the frame back |
| `both_tss_load_the_kernel_directory` | `MAIN.cr3` = `DOUBLE_FAULT.cr3` = CR3 |
| [`test_paging.py`](../toolchain/test-paging.md) | In QEMU: guard page → logged #DF, `peek` → logged #PF, `map` |
