//! Hardware interrupt dispatch (step 7): IRQ n arrives as vector 32 + n (see `pic.rs`).
//!
//! **Interrupt handlers take no lock that code with interrupts on may hold.** On one CPU, a handler
//! that waits for a lock the interrupted code holds would wait forever. So the handlers here touch
//! atomics (the tick count) and the lock-free ring buffers of the keyboard and COM1; all printing
//! happens in `kmain`'s idle loop. The locks: the timer calls `tasks::preempt` (step 11), which
//! takes the scheduler lock, and every 10 ticks `view::tick`, which takes the scheduler and the
//! process table with `try_lock`. Every other holder has interrupts off, so the handler can never
//! find them taken.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::{keyboard, pic, pit, serial};

/// Interrupts per IRQ line, spurious ones not included.
pub static COUNTS: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
/// Spurious IRQ7 and IRQ15 (see `pic::is_spurious`).
pub static SPURIOUS: AtomicU32 = AtomicU32::new(0);

/// Called by the interrupt dispatcher with interrupts off (interrupt gates).
pub fn handle(irq: u32) {
    let irq = irq as u8;
    if pic::is_spurious(irq) {
        SPURIOUS.fetch_add(1, Ordering::Relaxed);
        if irq == 15 {
            pic::eoi_master(); // the master did see the cascade line
        }
        return;
    }
    // EOI first: from step 11 the timer handler may switch to another task and come back much
    // later. With IF = 0 until `iret`, no new interrupt can arrive in between.
    pic::eoi(irq);
    COUNTS[irq as usize].fetch_add(1, Ordering::Relaxed);
    match irq {
        pic::TIMER => {
            crate::view::tick(pit::tick());
            crate::tasks::preempt(); // may switch tasks: this handler resumes when this task runs again
        }
        pic::KEYBOARD => keyboard::interrupt(),
        pic::COM1 => serial::interrupt(),
        _ => {} // masked; if one comes anyway, it is counted and acknowledged, nothing else
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::arch::asm;

    fn counts(irq: usize) -> (u32, u32) {
        (COUNTS[irq].load(Ordering::Relaxed), SPURIOUS.load(Ordering::Relaxed))
    }

    // A software `int` reaches the IRQ path with IF = 0 (an interrupt gate), but the PIC has
    // nothing in service: for IRQ7 and IRQ15 that is exactly what a spurious IRQ looks like.

    #[test_case]
    fn a_spurious_irq7_is_counted_without_eoi() {
        let (count, spurious) = counts(7);
        // SAFETY: vector 39 is an interrupt gate to the IRQ7 stub, which returns.
        unsafe { asm!("int 0x27", options(nomem, nostack)) };
        assert_eq!(counts(7), (count, spurious + 1));
        assert_eq!(pic::in_service(), 0);
    }

    #[test_case]
    fn a_spurious_irq15_is_counted_without_eoi() {
        let (count, spurious) = counts(15);
        // SAFETY: vector 47, as above.
        unsafe { asm!("int 0x2f", options(nomem, nostack)) };
        assert_eq!(counts(15), (count, spurious + 1));
        assert_eq!(pic::in_service(), 0);
    }

    #[test_case]
    fn an_unexpected_irq_is_counted_and_acknowledged() {
        let (count, spurious) = counts(5);
        // SAFETY: vector 37, as above. The EOI with nothing in service changes nothing.
        unsafe { asm!("int 0x25", options(nomem, nostack)) };
        assert_eq!(counts(5), (count + 1, spurious));
        assert_eq!(pic::in_service(), 0);
    }
}
