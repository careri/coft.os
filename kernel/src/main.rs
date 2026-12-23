//! The kernel binary.
//!
//! There is no OS underneath and no C runtime, so there is no `main`. A Multiboot loader jumps to
//! `_start` in [`boot`], which sets up a stack and calls [`kmain`].

#![no_std]
#![no_main]

mod boot;

use core::arch::asm;
use core::panic::PanicInfo;

/// The first Rust code to run, called by `_start` in [`boot`].
///
/// `magic` is the value the bootloader left in EAX, and `multiboot_info` the physical address of
/// the Multiboot information structure (EBX).
pub extern "C" fn kmain(magic: u32, multiboot_info: u32) -> ! {
    if magic != boot::BOOTLOADER_MAGIC {
        // Not started by a Multiboot loader: the info pointer means nothing. Nothing to print to
        // yet (step 3), so stop.
        halt_forever();
    }
    let _ = multiboot_info; // parsed at step 8
    halt_forever()
}

/// Called on `panic!`. There is no unwinding (`panic = abort`) and nowhere to print yet (step 3),
/// so it stops the CPU, with interrupts off so no handler runs after the panic.
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    // SAFETY: `cli` only clears the interrupt flag; we never return to code that expects it set.
    unsafe { asm!("cli", options(nomem, nostack)) };
    halt_forever()
}

/// Stop the CPU. `hlt` waits for the next interrupt; the loop goes back to sleep if one arrives.
fn halt_forever() -> ! {
    loop {
        // SAFETY: `hlt` only pauses the CPU until the next interrupt; it touches no memory.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}
