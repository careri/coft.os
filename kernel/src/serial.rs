//! Serial port output: a 16550 UART on COM1.
//!
//! Every PC has (or emulates) 16550-compatible serial ports. QEMU's `-serial stdio` connects COM1
//! to the terminal, so bytes written here appear where `run.py` was started. This is the kernel's
//! main log: it works before the screen does, and a test script can read it.
//!
//! The UART is programmed through 8 consecutive I/O ports starting at its base address.

use core::fmt;

use crate::port::{inb, outb};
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
const FIFO_ENABLE_AND_CLEAR: u8 = 0xC7; // enable, clear receive + transmit FIFOs, 14-byte threshold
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
            outb(self.base + INTERRUPT_ENABLE, 0x00); // polling only, no IRQs (step 7 may change this)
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
            while inb(self.base + LINE_STATUS) & LINE_STATUS_TRANSMIT_EMPTY == 0 {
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
