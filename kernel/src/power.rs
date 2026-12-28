//! Reboot and halt, for the command line (step 7b).

use core::arch::asm;
use core::sync::atomic::Ordering;

use crate::pit;
use crate::port::{inb, outb};

const CONTROLLER_STATUS: u16 = 0x64;
const CONTROLLER_COMMAND: u16 = 0x64;
/// Status bit 1: the controller has not yet taken the last command or data byte.
const INPUT_FULL: u8 = 0x02;
/// 8042 command: pulse output line 0, which is wired to the CPU's reset.
const PULSE_RESET: u8 = 0xFE;
/// How long to wait for the reset before the fallback: 100 ms.
const RESET_TICKS: u32 = pit::HZ / 10;

/// Reset the machine. Under `run.py` (`-no-reboot`) QEMU exits with status 0 instead.
///
/// The usual way is the keyboard controller's reset line. If the machine still runs 100 ms later,
/// a triple fault: an empty IDT, then `int3`, which the CPU can deliver nowhere, so it resets.
/// Call with interrupts on (the command line runs that way): the wait counts timer ticks.
pub fn reboot() -> ! {
    // SAFETY: the 8042's status and command ports; PULSE_RESET only resets the machine.
    unsafe {
        for _ in 0..100_000 {
            if inb(CONTROLLER_STATUS) & INPUT_FULL == 0 {
                break;
            }
        }
        outb(CONTROLLER_COMMAND, PULSE_RESET);
    }
    let start = pit::TICKS.load(Ordering::Relaxed);
    while pit::TICKS.load(Ordering::Relaxed).wrapping_sub(start) < RESET_TICKS {
        // SAFETY: wait for the next interrupt with interrupts on.
        unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
    }
    let empty: [u16; 3] = [0; 3]; // IDTR: limit 0, base 0
    // SAFETY: deliberately unrecoverable: with no IDT, `int3` faults, the fault cannot be
    // delivered either, and the CPU shuts down (a triple fault), which resets the machine.
    unsafe {
        asm!("cli", "lidt [{}]", "int3", in(reg) empty.as_ptr(), options(nostack));
    }
    crate::halt_forever()
}

/// Stop the CPU for good: interrupts off, then `hlt`.
pub fn halt() -> ! {
    // SAFETY: `cli` only clears the interrupt flag; nothing runs after this.
    unsafe { asm!("cli", options(nomem, nostack)) };
    crate::halt_forever()
}
