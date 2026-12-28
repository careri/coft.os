//! The 8259A Programmable Interrupt Controllers (step 7).
//!
//! A PC has two, cascaded. The master takes IRQ0–7 (timer, keyboard, ...) and the slave IRQ8–15;
//! the slave's output is wired to the master's IRQ2. When a line rises, the PIC raises the CPU's
//! interrupt pin and hands over a vector: its base + the IRQ number.
//!
//! At power-on the BIOS leaves the master's base at 8, so IRQ0–7 would arrive as vectors 8–15, on
//! top of the CPU exceptions (the timer would look like a double fault). `init` moves them to
//! 32–47. After each interrupt the handler must send an EOI ("end of interrupt"), or the PIC
//! delivers no further interrupt of that priority or lower.

use crate::port::{inb, outb};

const MASTER_COMMAND: u16 = 0x20;
const MASTER_DATA: u16 = 0x21;
const SLAVE_COMMAND: u16 = 0xA0;
const SLAVE_DATA: u16 = 0xA1;

/// ICW1: initialise, edge-triggered, cascaded, ICW4 follows.
const ICW1_INIT: u8 = 0x11;
/// ICW4: 8086 mode (not the 8080's).
const ICW4_8086: u8 = 0x01;
/// OCW2: non-specific end of interrupt.
const EOI: u8 = 0x20;
/// OCW3: the next read of the command port returns the In-Service Register.
const READ_ISR: u8 = 0x0B;

pub const MASTER_BASE: u8 = 32;
pub const SLAVE_BASE: u8 = 40;
/// The slave is wired to the master's IRQ2.
const CASCADE_IRQ: u8 = 2;

pub const TIMER: u8 = 0;
pub const KEYBOARD: u8 = 1;
pub const COM1: u8 = 4;

/// Open IRQs after `init`: the timer, the keyboard, the cascade and COM1 (bits clear = open).
pub const INITIAL_MASK: u16 = !(1 << TIMER | 1 << KEYBOARD | 1 << CASCADE_IRQ | 1 << COM1);

/// An I/O write to an unused port: a short delay, which old PICs need between writes.
fn wait() {
    // SAFETY: port 0x80 is the POST diagnostic port; writing it has no effect besides the delay.
    unsafe { outb(0x80, 0) };
}

/// Remap the PICs to vectors 32–47 and open only the timer, the keyboard, the cascade and COM1. Call
/// with interrupts off.
pub fn init() {
    // SAFETY: the standard 8259A initialisation sequence. Interrupts are off, so no IRQ arrives
    // half-way.
    unsafe {
        outb(MASTER_COMMAND, ICW1_INIT);
        wait();
        outb(SLAVE_COMMAND, ICW1_INIT);
        wait();
        outb(MASTER_DATA, MASTER_BASE); // ICW2: vector base
        wait();
        outb(SLAVE_DATA, SLAVE_BASE);
        wait();
        outb(MASTER_DATA, 1 << CASCADE_IRQ); // ICW3: which master line has a slave
        wait();
        outb(SLAVE_DATA, CASCADE_IRQ); // ICW3: the slave's cascade identity
        wait();
        outb(MASTER_DATA, ICW4_8086);
        wait();
        outb(SLAVE_DATA, ICW4_8086);
        wait();
    }
    set_mask(INITIAL_MASK);
}

/// The Interrupt Mask Registers of both PICs: bit n set = IRQ n blocked.
#[cfg(test)]
pub fn mask() -> u16 {
    // SAFETY: reading a PIC data port outside initialisation returns its mask, nothing else.
    unsafe { u16::from(inb(MASTER_DATA)) | u16::from(inb(SLAVE_DATA)) << 8 }
}

pub fn set_mask(mask: u16) {
    // SAFETY: writing a PIC data port outside initialisation sets its mask.
    unsafe {
        outb(MASTER_DATA, mask as u8);
        outb(SLAVE_DATA, (mask >> 8) as u8);
    }
}

/// The In-Service Registers: bit n set = IRQ n is being handled (its EOI not yet sent).
pub fn in_service() -> u16 {
    // SAFETY: OCW3 selects the ISR for the next read of the command port.
    unsafe {
        outb(MASTER_COMMAND, READ_ISR);
        outb(SLAVE_COMMAND, READ_ISR);
        u16::from(inb(MASTER_COMMAND)) | u16::from(inb(SLAVE_COMMAND)) << 8
    }
}

/// True for a spurious IRQ7 or IRQ15: the PIC raised the line, but the request was gone by the
/// time the CPU asked for the vector, so it reports its lowest priority instead. It is not in
/// service, and must get no EOI from its own PIC (a spurious IRQ15 still needs one to the master,
/// which did see the cascade line).
pub fn is_spurious(irq: u8) -> bool {
    (irq == 7 || irq == 15) && in_service() & 1 << irq == 0
}

/// End of interrupt for `irq`: to the slave first for IRQ8–15, then to the master (it routed the
/// slave's interrupt through IRQ2).
pub fn eoi(irq: u8) {
    // SAFETY: a non-specific EOI clears the highest in-service bit: the IRQ being handled.
    unsafe {
        if irq >= 8 {
            outb(SLAVE_COMMAND, EOI);
        }
        outb(MASTER_COMMAND, EOI);
    }
}

/// EOI to the master only: after a spurious IRQ15.
pub fn eoi_master() {
    // SAFETY: as in `eoi`.
    unsafe { outb(MASTER_COMMAND, EOI) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn only_timer_keyboard_cascade_and_com1_are_open() {
        assert_eq!(mask(), 0xFFE8);
        assert_eq!(mask(), INITIAL_MASK);
    }

    #[test_case]
    fn nothing_is_in_service_between_interrupts() {
        assert_eq!(in_service(), 0);
    }
}
