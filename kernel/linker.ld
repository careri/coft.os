/* Kernel memory layout (step 9): a small low part, the rest in the higher half.
 *
 * .multiboot and .boot come before paging is on, so they are linked where they are loaded:
 * physical 1 MiB. They hold the Multiboot header and `_start`, which turns paging on and jumps to `_start_high`.
 * Everything else is linked at 0xC0000000 + its load address (VMA = LMA + KERNEL_BASE), so the
 * file still loads at 1 MiB and up, and runs at 0xC01xxxxx.
 * Below 1 MiB is BIOS data, VGA memory and ROMs (see docs/kernel/memory-map.md). */

ENTRY(_start)

KERNEL_BASE = 0xC0000000;

SECTIONS
{
    . = 1M;
    __boot_start = .;

    /* The Multiboot 1 header first: it must be in the first 8 KiB of the file, 4-byte aligned.
     * KEEP stops the linker from dropping it as unused (nothing references it). Its own section,
     * not code, so disassemblers leave it alone. */
    .multiboot :
    {
        KEEP(*(.multiboot))
    }

    .boot :
    {
        *(.boot .boot.*)
    }

    __boot_end = .;
    . = ALIGN(4K) + KERNEL_BASE;
    __kernel_start = .;

    /* Read-only from step 9 (CR0.WP): __text_start..__rodata_end, whole pages. */
    .text ALIGN(4K) : AT(ADDR(.text) - KERNEL_BASE)
    {
        __text_start = .;
        *(.text .text.*)
    }

    .rodata ALIGN(4K) : AT(ADDR(.rodata) - KERNEL_BASE)
    {
        *(.rodata .rodata.*)
        . = ALIGN(4K);
        __rodata_end = .;
    }

    .data ALIGN(4K) : AT(ADDR(.data) - KERNEL_BASE)
    {
        *(.data .data.*)
    }

    /* The guard page comes first and stays unmapped: the boot stack starts right above it, so an
     * overflow faults instead of running into other data. */
    .bss ALIGN(4K) : AT(ADDR(.bss) - KERNEL_BASE)
    {
        __guard_page = .;
        . += 4K;
        KEEP(*(.bss.boot_stack))
        *(COMMON)
        *(.bss .bss.*)
    }

    __kernel_end = .;

    ASSERT(__text_start % 4K == 0 && __rodata_end % 4K == 0, "read-only range not page aligned")
    ASSERT(__guard_page % 4K == 0, "guard page not page aligned")
    ASSERT(__kernel_end - KERNEL_BASE <= 4M, "kernel image past 4 MiB: the boot page table maps 0-4 MiB only")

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
