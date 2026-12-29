//! Boot: the Multiboot 1 header, the `_start` stub, and the switch to the higher half.
//!
//! QEMU's `-kernel` (or GRUB) finds the header in the first 8 KiB of the file, loads the kernel at
//! 1 MiB and jumps to `_start` in 32-bit protected mode with paging and interrupts off. There is
//! no stack yet, so `_start` must be assembly. It runs at its physical address (section `.boot`,
//! linked low) and turns paging on with a boot page table that maps physical 0-4 MiB twice: at 0
//! (so the next instruction still runs) and at 0xC0000000 (where the rest of the kernel is
//! linked). Then it jumps to `_start_high`, which sets up the stack and calls the Rust `kmain`.
//! `paging::init` later switches to the kernel's own page directory, without the low copy.
//!
//! State on entry (Multiboot 1 spec, section 3.2):
//! - EAX = 0x2BADB002, proving a Multiboot loader started us
//! - EBX = physical address of the Multiboot information structure (memory map, modules)
//! - CS/DS/ES/SS = flat 4 GiB segments, but the GDT they came from may be gone: `kmain` loads ours (`gdt`)
//! - EFLAGS: only IF (off) and VM (off) are defined; `_start` clears all flags

use core::arch::global_asm;

/// Identifies the header to the loader.
const HEADER_MAGIC: u32 = 0x1BAD_B002;
/// Bit 0: align modules on 4 KiB pages. Bit 1: provide the memory map (`mem_*` and `mmap_*`).
const HEADER_FLAGS: u32 = (1 << 0) | (1 << 1);
/// `magic + flags + checksum` must be 0 (mod 2^32).
const HEADER_CHECKSUM: u32 = 0u32.wrapping_sub(HEADER_MAGIC).wrapping_sub(HEADER_FLAGS);

/// The value a Multiboot 1 loader leaves in EAX.
pub const BOOTLOADER_MAGIC: u32 = 0x2BAD_B002;

/// Size of the boot stack. Kernel tasks get their own stacks at step 11.
const STACK_SIZE: usize = 16 * 1024;

/// Virtual = physical + this, for the kernel's high sections (`linker.ld`).
const KERNEL_BASE: u32 = crate::paging::KERNEL_BASE;
/// Page table entry flags: present, writable.
const PRESENT_WRITABLE: u32 = 0x3;
/// CR0 bits: paging, and write protection also for ring 0.
const CR0_PG_WP: u32 = (1 << 31) | (1 << 16);
/// The page directory entry for 0xC0000000: 0xC0000000 >> 22.
const HIGH_PDE: u32 = KERNEL_BASE >> 22;

global_asm!(
    // The header. `linker.ld` puts `.multiboot` first, so it lands in the first 8 KiB of the file.
    ".section .multiboot, \"a\"",
    ".balign 4",
    ".long {magic}",
    ".long {flags}",
    ".long {checksum}",

    // The boot stack: zeroed memory in .bss. The stack grows down, so ESP starts at the top.
    // `linker.ld` puts it right above the guard page, so an overflow faults.
    ".section .bss.boot_stack, \"aw\", @nobits",
    ".balign 16",
    ".global boot_stack_bottom",
    "boot_stack_bottom:",
    ".skip {stack_size}",
    ".global boot_stack_top",
    "boot_stack_top:",

    // The boot page directory and its one page table, in .bss (high, zeroed by the loader). Only
    // used until `paging::init`.
    ".section .bss.boot_paging, \"aw\", @nobits",
    ".balign 4096",
    "boot_page_directory:",
    ".skip 4096",
    "boot_page_table:",
    ".skip 4096",

    // Runs at its physical address, paging off. Symbols of the high sections are virtual, so each
    // use subtracts KERNEL_BASE. EAX (magic) and EBX (Multiboot info) are kept for `kmain`.
    ".section .boot, \"ax\"",
    ".global _start",
    ".type _start, @function",
    "_start:",
    // The page table: entry i maps page i to frame i, present and writable: physical 0-4 MiB.
    "    mov edi, offset boot_page_table - {base}",
    "    mov edx, {pte_flags}",
    "    mov ecx, 1024",
    "1:  mov [edi], edx",
    "    add edi, 4",
    "    add edx, 4096",
    "    dec ecx",
    "    jnz 1b",
    // The same table at 0 (identity: the next instructions run on) and at 0xC0000000.
    "    mov edx, offset boot_page_table - {base} + {pte_flags}",
    "    mov [boot_page_directory - {base}], edx",
    "    mov [boot_page_directory - {base} + {high_pde} * 4], edx",
    "    mov ecx, offset boot_page_directory - {base}",
    "    mov cr3, ecx",
    "    mov ecx, cr0",
    "    or ecx, {cr0_bits}",
    "    mov cr0, ecx",
    // An absolute jump: a relative one would land at 0xC0000000 below where it is meant to.
    "    mov ecx, offset _start_high",
    "    jmp ecx",
    ".size _start, . - _start",

    // From here on the kernel runs at its linked, high addresses.
    ".section .text._start_high, \"ax\"",
    ".global _start_high",
    ".type _start_high, @function",
    "_start_high:",
    "    mov esp, offset boot_stack_top",
    // Multiboot only defines some EFLAGS bits. Start from a known state: all flags clear. This
    // also clears the direction flag, which Rust assumes is clear (string ops count up).
    "    push 0",
    "    popfd",
    "    sub esp, 8",          // keep ESP 16-byte aligned at the call (2 pushes of 4 bytes follow)
    "    push ebx",            // arg 2: Multiboot info address
    "    push eax",            // arg 1: bootloader magic
    "    call {kmain}",
    // kmain never returns; if it ever did, stop here for good.
    "2:  cli",
    "    hlt",
    "    jmp 2b",

    magic = const HEADER_MAGIC,
    flags = const HEADER_FLAGS,
    checksum = const HEADER_CHECKSUM,
    stack_size = const STACK_SIZE,
    base = const KERNEL_BASE,
    pte_flags = const PRESENT_WRITABLE,
    high_pde = const HIGH_PDE,
    cr0_bits = const CR0_PG_WP,
    kmain = sym crate::kmain,
);

unsafe extern "C" {
    static boot_stack_top: u8;
}

/// Top of the boot stack: task 0's kernel stack (its `esp0`, step 12).
pub fn stack_top() -> u32 {
    &raw const boot_stack_top as u32
}
