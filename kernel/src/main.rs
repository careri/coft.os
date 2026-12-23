//! The kernel binary.
//!
//! Step 1: a freestanding binary. There is no OS underneath and no C runtime, so there is no
//! `main`: the linker script makes `_start` the entry point. Nothing calls it yet; step 2 adds a
//! Multiboot header and a boot stub that sets up a stack and jumps here.

#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

/// Entry point. The name must be exactly `_start` (see `ENTRY` in `linker.ld`), so it is not mangled.
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    halt_forever()
}

/// Called on `panic!`. There is no unwinding (`panic = abort`) and nowhere to print yet (step 3),
/// so it just stops the CPU.
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    halt_forever()
}

/// Stop the CPU. `hlt` waits for the next interrupt; the loop goes back to sleep if one arrives.
fn halt_forever() -> ! {
    loop {
        // SAFETY: `hlt` only pauses the CPU until the next interrupt; it touches no memory.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}
