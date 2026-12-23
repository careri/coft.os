/* Kernel memory layout: one static image loaded at physical 1 MiB.
 * Below 1 MiB is BIOS data, VGA memory and ROMs (see docs/kernel/memory-map.md). */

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

    /* Not loaded into memory (address 0): debug info for gdb and the compiler's version string.
     * Listed by name because build.rs links with --orphan-handling=error. */
    .comment            0 : { *(.comment) }
    .debug_abbrev       0 : { *(.debug_abbrev) }
    .debug_addr         0 : { *(.debug_addr) }
    .debug_aranges      0 : { *(.debug_aranges) }
    .debug_frame        0 : { *(.debug_frame) }
    .debug_info         0 : { *(.debug_info) }
    .debug_line         0 : { *(.debug_line) }
    .debug_line_str     0 : { *(.debug_line_str) }
    .debug_loc          0 : { *(.debug_loc) }
    .debug_loclists     0 : { *(.debug_loclists) }
    .debug_pubnames     0 : { *(.debug_pubnames) }
    .debug_pubtypes     0 : { *(.debug_pubtypes) }
    .debug_ranges       0 : { *(.debug_ranges) }
    .debug_rnglists     0 : { *(.debug_rnglists) }
    .debug_str          0 : { *(.debug_str) }
    .debug_str_offsets  0 : { *(.debug_str_offsets) }
    /* Symbol and section name tables the linker generates itself. */
    .symtab             0 : { *(.symtab) }
    .strtab             0 : { *(.strtab) }
    .shstrtab           0 : { *(.shstrtab) }

    /* Unwind tables are useless with panic = abort. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr)
    }
}
