/* User programs (step 12): linked at 0x00400000, the start of the kernel's program page table
 * (0x00400000-0x007FFFFF). Each output section starts on a page, so the loader can give each its
 * own page flags (code read-only, data writable). */
ENTRY(_start)

SECTIONS
{
    . = 0x400000;
    .text   ALIGN(4K) : { *(.text .text.*) }
    .rodata ALIGN(4K) : { *(.rodata .rodata.*) }
    .data   ALIGN(4K) : { *(.data .data.*) }
    .bss    ALIGN(4K) : { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) *(.comment) }
    ASSERT(. <= 0x800000, "user program larger than its 4 MiB page table")
}
