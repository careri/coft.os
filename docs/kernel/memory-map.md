# Physical memory map

Where things are in the first megabytes of a PC's physical memory, and where the kernel goes.
[`linker.ld`](linker-script.md) places the kernel at 1 MiB because everything below is taken.

```
 RAM top    ┌──────────────────────────────┐  32 MiB with run.py's -m 32M
            │ free memory                  │  handed out by the frame allocator (step 8)
            │ cmdline, loader name strings │  QEMU puts them here; reserved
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
