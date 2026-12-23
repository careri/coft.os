/* Kernel memory layout: one static image loaded at physical 1 MiB.
 * Below 1 MiB is BIOS data, VGA memory and ROMs (see the roadmap's memory map). */

ENTRY(_start)

SECTIONS
{
    . = 1M;
    __kernel_start = .;

    /* Multiboot 1 header: must be in the first 8 KiB of the file, 4-byte aligned. KEEP stops
     * the linker from dropping it as unused (nothing references it). */
    .multiboot :
    {
        KEEP(*(.multiboot))
    }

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
