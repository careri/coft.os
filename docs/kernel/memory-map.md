# Physical memory map

Where things are in the first megabytes of a PC's physical memory, and where the kernel goes.
[`linker.ld`](linker-script.md) places the kernel at 1 MiB because everything below is taken.

```
 RAM top    ┌──────────────────────────────┐  32 MiB with run.py's -m 32M
            │ free memory                  │  handed out by the frame allocator (step 8)
 ~kernel end├──────────────────────────────┤  __kernel_end
            │ .bss  (boot stack)           │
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
