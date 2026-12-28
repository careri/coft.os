//! Hardware interrupt dispatch (step 7): IRQ n arrives as vector 32 + n (see `pic.rs`).
//!
//! **Interrupt handlers never take a lock.** On one CPU, a handler that waits for a lock the
//! interrupted code holds would wait forever. So the handlers here only touch atomics (the tick
//! count) and the keyboard's lock-free ring buffer; all printing happens in `kmain`'s idle loop.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::{keyboard, pic, pit};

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
        pic::TIMER => pit::tick(),
        pic::KEYBOARD => keyboard::interrupt(),
        _ => {} // masked; if one comes anyway, it is counted and acknowledged, nothing else
    }
}
