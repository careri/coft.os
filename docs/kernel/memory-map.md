# Physical memory map

Where things are in the first megabytes of a PC's physical memory, and where the kernel goes.
[`linker.ld`](linker-script.md) places the kernel at 1 MiB because everything below is taken.

```
 RAM top    ┌──────────────────────────────┐  32 MiB with run.py's -m 32M
            │ free memory                  │  handed out by the frame allocator (step 8)
            │ cmdline, loader name strings │  QEMU puts them here; reserved
            │ modules (the ramdisk)        │  run.py's -initrd (step 13); reserved. Must stay small:
            │                              │  paging::init needs frames below 4 MiB
 ~kernel end├──────────────────────────────┤  __kernel_end
            │ .bss  (boot stack, bitmaps)  │
            │ .data                        │
            │ .rodata                      │  the kernel ELF, see linker-script.md
            │ .text  ◄─ _start             │
            │ .multiboot                   │
 0x00100000 ├──────────────────────────────┤  1 MiB, __kernel_start
            │ BIOS ROM                     │  0xF0000–0xFFFFF
            │ option ROMs                  │  0xC0000–0xEFFFF
            │ VGA memory; text at 0xB8000  │  0xA0000–0xBFFFF
            │ EBDA                         │  just below 0xA0000
            │ conventional memory          │  Multiboot info lives here (QEMU: ~0x9500)
            │ BDA                          │  0x400–0x4FF
 0x00000000 │ IVT (real mode)              │  0x000–0x3FF
            └──────────────────────────────┘
```

| Abbreviation | Meaning |
|--------------|---------|
| IVT | Interrupt Vector Table: the real-mode interrupt handlers the BIOS uses |
| BDA | BIOS Data Area: BIOS variables (serial port addresses, keyboard buffer, ...) |
| EBDA | Extended BIOS Data Area: more BIOS data; its size varies |
| VGA | Video Graphics Array: writing to 0xB8000 puts characters on screen (step 3) |
| ROM | Read-Only Memory: BIOS code, and option ROMs of cards such as the video card |

Nothing below 1 MiB may be handed out as free memory (step 8), even where the Multiboot memory
map calls it usable: the Multiboot info and the BIOS areas live there.

The memory map QEMU gives with `-m 32M` (the `mem` command prints it):

| Range | Type |
|-------|------|
| 0x00000000–0x0009FBFF | available (but below 1 MiB: never handed out) |
| 0x0009FC00–0x0009FFFF | reserved (EBDA) |
| 0x000F0000–0x000FFFFF | reserved (BIOS ROM) |
| 0x00100000–0x01FDFFFF | available: 7904 frames, the kernel at the bottom |
| 0x01FE0000–0x01FFFFFF | reserved |
| 0xFFFC0000–0xFFFFFFFF | reserved (the BIOS ROM's high alias) |

See [frames.md](frames.md) for how the allocator turns this into free frames.

## Virtual memory (from step 9)

With paging on, every address the CPU uses is virtual ([paging.md](paging.md)). The low 3 GiB are
for the user program (step 12, [user-mode.md](user-mode.md)); the kernel lives in the high 1 GiB:

```
 0xFFFFFFFF ┌──────────────────────────────┐
            │ free                         │
 0xF1200000 ├──────────────────────────────┤
            │ task stacks (step 11)        │  64 slots × 32 KiB: 16 KiB guard + 16 KiB stack (tasks.md)
 0xF1000000 ├──────────────────────────────┤
            │ kernel heap (step 10)        │  grows up from 64 KiB, at most 16 MiB (heap.md)
 0xF0000000 ├──────────────────────────────┤  0xC0000000 + 768 MiB: the direct map never goes past
            │ (unused with less RAM)       │
            ├──────────────────────────────┤  0xC0000000 + end of RAM (32 MiB: ~0xC1FE0000)
            │ direct map of physical RAM   │  phys_to_virt(p) = p + 0xC0000000
            │   kernel .bss .data   RW     │  guard page below the boot stack: not mapped
            │   kernel .rodata .text RO    │
 0xC0101000 │   (= physical 0x101000)      │
            │ VGA 0xC00B8000, BIOS areas   │
 0xC0000000 ├──────────────────────────────┤
            │ user stack page              │  0xBFFFF000, U/S RW, while a program runs (step 12)
 0xBFFFF000 ├──────────────────────────────┤
            │ not mapped                   │  any access is a page fault
 0x00800000 ├──────────────────────────────┤
            │ user program (step 12)       │  its ELF segments, U/S; one page table
 0x00400000 ├──────────────────────────────┤
            │ not mapped                   │  null pointers fault
 0x00000000 └──────────────────────────────┘
```

Only during the first instructions of the boot is physical 0–4 MiB also mapped at 0 (the boot
stub's identity mapping); `paging::init` drops it. The boot page directory and table (8 KiB in
`.bss`) stay unused after that.
