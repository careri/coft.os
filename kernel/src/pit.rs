//! The 8254 Programmable Interval Timer (step 7).
//!
//! A counter clocked at 1.193182 MHz (a third of the original PC's 3.58 MHz video crystal). Channel
//! 0 counts down from a divisor and, in mode 2 (rate generator), pulses IRQ0 each time it wraps:
//! 1193182 / divisor interrupts a second. The BIOS leaves divisor 65536 (18.2 Hz); `init` sets
//! 11932, 100 Hz.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::port::outb;
#[cfg(test)]
use crate::port::inb;

const CHANNEL_0: u16 = 0x40;
const COMMAND: u16 = 0x43;
const INPUT_HZ: u32 = 1_193_182;

/// Channel 0, low byte then high byte, mode 2 (rate generator), binary.
const CHANNEL_0_MODE_2: u8 = 0b00_11_010_0;

pub const HZ: u32 = 100;
pub const DIVISOR: u16 = ((INPUT_HZ + HZ / 2) / HZ) as u16; // 11932: 99.998 Hz

/// Timer interrupts since `init`. 32 bits: a 64-bit atomic needs `cmpxchg8b`, which a 486 lacks.
/// At 100 Hz it wraps after 497 days.
pub static TICKS: AtomicU32 = AtomicU32::new(0);

pub fn init() {
    // SAFETY: programming channel 0 of the PIT, which only drives IRQ0.
    unsafe {
        outb(COMMAND, CHANNEL_0_MODE_2);
        outb(CHANNEL_0, DIVISOR as u8);
        outb(CHANNEL_0, (DIVISOR >> 8) as u8);
    }
}

/// IRQ0. Only an atomic: interrupt handlers take no locks.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

pub fn uptime_seconds() -> u32 {
    TICKS.load(Ordering::Relaxed) / HZ
}

/// The channel's status byte (read-back command 0xE2: status only, channel 0): its mode and
/// access bits as programmed, as the 8254 itself reports them.
#[cfg(test)]
fn status() -> u8 {
    // SAFETY: read-back latches the status; the next read of the channel port returns it.
    unsafe {
        outb(COMMAND, 0xE2);
        inb(CHANNEL_0)
    }
}

/// The current count of channel 0 (latch command, then low and high byte).
#[cfg(test)]
fn count() -> u16 {
    // SAFETY: the latch command freezes a copy of the count for the two reads.
    unsafe {
        outb(COMMAND, 0x00);
        let low = inb(CHANNEL_0);
        let high = inb(CHANNEL_0);
        u16::from(low) | u16::from(high) << 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn channel_0_runs_in_mode_2() {
        // Status: bits 5–4 access (3 = low then high), bits 3–1 mode (2), bit 0 BCD (0).
        assert_eq!(status() & 0x3F, 0b11_010_0);
    }

    #[test_case]
    fn the_count_stays_below_the_divisor() {
        for _ in 0..20 {
            let count = count();
            assert!(count <= DIVISOR, "count {count}");
        }
    }

    #[test_case]
    fn ticks_arrive() {
        let start = TICKS.load(Ordering::Relaxed);
        // SAFETY: interrupts on for the wait, off again after; the handlers are installed. Each
        // `hlt` ends at the next interrupt; if the timer never fires, the runner's timeout fails
        // the test.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            while TICKS.load(Ordering::Relaxed) < start + 3 {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
            core::arch::asm!("cli", options(nomem, nostack));
        }
        assert!(TICKS.load(Ordering::Relaxed) >= start + 3);
    }
}
