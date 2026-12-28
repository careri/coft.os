//! Boot: the Multiboot 1 header and the `_start` stub.
//!
//! QEMU's `-kernel` (or GRUB) finds the header in the first 8 KiB of the file, loads the kernel at
//! 1 MiB and jumps to `_start` in 32-bit protected mode with paging and interrupts off. There is
//! no stack yet, so `_start` must be assembly: it sets up a stack, then calls the Rust `kmain`.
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

global_asm!(
    // The header. `linker.ld` puts `.multiboot` first, so it lands in the first 8 KiB of the file.
    ".section .multiboot, \"a\"",
    ".balign 4",
    ".long {magic}",
    ".long {flags}",
    ".long {checksum}",

    // The boot stack: zeroed memory in .bss. The stack grows down, so ESP starts at the top.
    ".section .bss.boot_stack, \"aw\", @nobits",
    ".balign 16",
    "boot_stack_bottom:",
    ".skip {stack_size}",
    "boot_stack_top:",

    ".section .text._start, \"ax\"",
    ".global _start",
    ".type _start, @function",
    "_start:",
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
    kmain = sym crate::kmain,
);
