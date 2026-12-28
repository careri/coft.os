//! Serial port output: a 16550 UART on COM1.
//!
//! Every PC has (or emulates) 16550-compatible serial ports. QEMU's `-serial stdio` connects COM1
//! to the terminal, so bytes written here appear where `run.py` was started. This is the kernel's
//! main log: it works before the screen does, and a test script can read it.
//!
//! The UART is programmed through 8 consecutive I/O ports starting at its base address.
//!
//! Receiving (step 7b): each byte typed in the terminal raises IRQ4; the handler moves it into a
//! lock-free ring buffer, which the idle loop reads (`pop`).

use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::port::{inb, outb};
use crate::ring::RingBuffer;
use crate::sync::SpinLock;

/// I/O base address of COM1.
const COM1: u16 = 0x3F8;

// Register offsets from the base. With DLAB (bit 7 of LINE_CONTROL) set, offsets 0 and 1 hold the
// baud rate divisor instead of the data and interrupt-enable registers.
const DATA: u16 = 0; // DLAB=0: send / receive byte.     DLAB=1: divisor low byte
const INTERRUPT_ENABLE: u16 = 1; // DLAB=0: which events raise IRQ4. DLAB=1: divisor high byte
const FIFO_CONTROL: u16 = 2;
const LINE_CONTROL: u16 = 3;
const MODEM_CONTROL: u16 = 4;
const LINE_STATUS: u16 = 5;

const LINE_CONTROL_DLAB: u8 = 0x80;
const LINE_CONTROL_8N1: u8 = 0x03; // 8 data bits, no parity, 1 stop bit
/// 115200 / divisor = baud rate. 1 = 115200 baud, the fastest a 16550 does.
const BAUD_DIVISOR: u16 = 1;
// Enable, clear the receive and transmit FIFOs, interrupt at 1 byte received (not 14: one IRQ per
// typed key, without the FIFO's 4-character timeout delay).
const FIFO_ENABLE_AND_CLEAR: u8 = 0x07;
const INTERRUPT_RECEIVED_DATA: u8 = 0x01; // IER bit 0: IRQ4 while a received byte waits
const LINE_STATUS_DATA_READY: u8 = 0x01;
const LINE_STATUS_OVERRUN: u8 = 0x02; // a byte arrived with the FIFO full and was lost
/// A bound on draining the receive FIFO: more than its 16 bytes, so a drain never stops with data
/// left (which would keep IRQ4 high, and an edge-triggered PIC would never see it again).
const DRAIN_LIMIT: usize = 32;
const MODEM_DTR_RTS_OUT2: u8 = 0x0B; // "data terminal ready", "request to send", OUT2
const LINE_STATUS_TRANSMIT_EMPTY: u8 = 0x20; // the transmit holding register can take a byte

pub struct SerialPort {
    base: u16,
}

impl SerialPort {
    /// # Safety
    /// `base` must be the I/O address of a 16550-compatible UART that nothing else drives.
    pub const unsafe fn new(base: u16) -> Self {
        Self { base }
    }

    /// A second handle on COM1, for the panic handler when `COM1_PORT` is locked.
    ///
    /// # Safety
    /// Only for the panic path: the holder of `COM1_PORT`'s lock must never run again. COM1 must
    /// already be initialised (`init()` runs first thing in `kmain`).
    pub unsafe fn for_panic() -> Self {
        // SAFETY: COM1 is the 16550 at 0x3F8; the caller guarantees nobody else drives it now.
        unsafe { Self::new(COM1) }
    }

    /// Program the UART: no interrupts, 115200 baud, 8N1, FIFOs on.
    pub fn init(&mut self) {
        // SAFETY: `new` guarantees `base` is a 16550; this is its documented setup sequence.
        unsafe {
            outb(self.base + INTERRUPT_ENABLE, 0x00); // no IRQs until `enable_receive`
            outb(self.base + LINE_CONTROL, LINE_CONTROL_DLAB);
            outb(self.base + DATA, (BAUD_DIVISOR & 0xFF) as u8);
            outb(self.base + INTERRUPT_ENABLE, (BAUD_DIVISOR >> 8) as u8);
            outb(self.base + LINE_CONTROL, LINE_CONTROL_8N1); // also clears DLAB
            outb(self.base + FIFO_CONTROL, FIFO_ENABLE_AND_CLEAR);
            outb(self.base + MODEM_CONTROL, MODEM_DTR_RTS_OUT2);
        }
    }

    /// Send one byte, waiting until the UART can take it.
    pub fn write_byte(&mut self, byte: u8) {
        // SAFETY: reading the line status has no side effects; writing DATA sends the byte.
        unsafe {
            loop {
                let status = inb(self.base + LINE_STATUS);
                count_overrun(status); // reading LSR clears the bit: count it here too
                if status & LINE_STATUS_TRANSMIT_EMPTY != 0 {
                    break;
                }
                core::hint::spin_loop();
            }
            outb(self.base + DATA, byte);
        }
    }
}

impl fmt::Write for SerialPort {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            // Terminals expect "\r\n"; Rust strings use "\n".
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

/// COM1, shared by everything that logs.
// SAFETY: COM1 is a 16550 at 0x3F8 on every PC, and only this kernel drives it.
pub static COM1_PORT: SpinLock<SerialPort> = SpinLock::new(unsafe { SerialPort::new(COM1) });

pub fn init() {
    COM1_PORT.lock().init();
}

/// Bytes received on COM1, from the IRQ4 handler to the idle loop.
static INPUT: RingBuffer<256> = RingBuffer::new();
/// Bytes the UART lost (LSR bit 1). A minimum: each LSR read clears the bit, and not every read
/// path can count it.
pub static OVERRUNS: AtomicU32 = AtomicU32::new(0);

fn count_overrun(status: u8) {
    if status & LINE_STATUS_OVERRUN != 0 {
        OVERRUNS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Read every byte waiting in the receive FIFO, bounded. `keep`: into `INPUT`, else dropped.
fn drain(keep: bool) {
    for _ in 0..DRAIN_LIMIT {
        // SAFETY: reading LSR has no side effect besides clearing its error bits; reading the data
        // register (DLAB is 0 after `init`) takes the byte.
        unsafe {
            let status = inb(COM1 + LINE_STATUS);
            count_overrun(status);
            if status & LINE_STATUS_DATA_READY == 0 {
                return;
            }
            let byte = inb(COM1 + DATA);
            if keep {
                INPUT.push(byte);
            }
        }
    }
}

/// Turn on receive interrupts. Call after `pic::init` and before `sti`: first drop what arrived
/// during the boot, or IRQ4 could already be high, and the PIC, which `pic::init` reset, would
/// never see an edge (the keyboard's problem in step 7, too).
pub fn enable_receive() {
    drain(false);
    // SAFETY: IER of COM1 (DLAB is 0 after `init`): interrupt on received data only.
    unsafe { outb(COM1 + INTERRUPT_ENABLE, INTERRUPT_RECEIVED_DATA) };
}

/// IRQ4. Ports read directly, not through `COM1_PORT`: interrupt handlers take no locks.
pub fn interrupt() {
    drain(true);
}

/// The next byte typed on COM1, if any.
pub fn pop() -> Option<u8> {
    INPUT.pop()
}

/// Used by `serial_print!`; not meant to be called directly.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use fmt::Write;
    let _ = COM1_PORT.lock().write_fmt(args);
}

/// Print to COM1 only.
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => { $crate::serial::_print(format_args!($($arg)*)) };
}

/// Print a line to COM1 only.
#[macro_export]
macro_rules! serial_println {
    () => { $crate::serial_print!("\n") };
    ($($arg:tt)*) => { $crate::serial::_print(format_args!("{}\n", format_args!($($arg)*))) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::arch::asm;

    /// MCR bit 4: the UART's transmitter is wired to its own receiver. In QEMU the receive
    /// interrupt still reaches the PIC; on a real PC loopback also cuts OUT2, so IRQ4 would not.
    const MODEM_LOOPBACK: u8 = 0x10;

    #[test_case]
    fn a_received_byte_raises_irq4_and_lands_in_the_input() {
        while pop().is_some() {}
        let mut got = [None; 3];
        // While in loopback nothing reaches the terminal, so a failed assert there would print
        // nothing: collect first, restore, then check.
        // SAFETY: COM1's ports; no lock is held (the harness printed this test's name and let go).
        unsafe {
            outb(COM1 + MODEM_CONTROL, MODEM_DTR_RTS_OUT2 | MODEM_LOOPBACK);
            for byte in [b'o', b'k'] {
                while inb(COM1 + LINE_STATUS) & LINE_STATUS_TRANSMIT_EMPTY == 0 {}
                outb(COM1 + DATA, byte);
            }
            let mut count = 0;
            for _ in 0..10 {
                // IF = 0 in tests: IRQ4 waits in the PIC until `sti`. Each tick ends the `hlt`.
                asm!("sti", "hlt", "cli", options(nomem, nostack));
                while let Some(byte) = pop() {
                    if count < got.len() {
                        got[count] = Some(byte);
                    }
                    count += 1;
                }
                if count >= 2 {
                    break;
                }
            }
            outb(COM1 + MODEM_CONTROL, MODEM_DTR_RTS_OUT2);
        }
        while pop().is_some() {}
        assert_eq!(got, [Some(b'o'), Some(b'k'), None]);
    }
}
