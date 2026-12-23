/* Kernel memory layout: one static image loaded at physical 1 MiB.
 * Below 1 MiB is BIOS data, VGA memory and ROMs (see the roadmap's memory map). */

ENTRY(_start)

SECTIONS
{
    . = 1M;
    __kernel_start = .;

    .text : ALIGN(4K)
    {
        *(.text .text.*)
    }

    .rodata : ALIGN(4K)
    {
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4K)
    {
        *(.data .data.*)
    }

    .bss : ALIGN(4K)
    {
        *(COMMON)
        *(.bss .bss.*)
    }

    __kernel_end = .;

    /* Unwind tables are useless with panic = abort. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr)
    }
}
