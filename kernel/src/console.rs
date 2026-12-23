//! `print!` and `println!`: write to the screen and to COM1 at once.
//!
//! The screen is what a person watching QEMU sees; COM1 is what ends up in the terminal and in test
//! logs. Normal kernel messages go to both. `serial_println!` (in `serial`) writes to COM1 only.

use core::fmt::{self, Write};

use crate::{serial, vga};

/// Used by `print!`; not meant to be called directly.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = vga::WRITER.lock().write_fmt(args);
    let _ = serial::COM1_PORT.lock().write_fmt(args);
}

/// Report a panic on both outputs, without waiting for locks.
///
/// The panic may have happened while a writer was locked (in the middle of a `println!`). Waiting
/// for that lock would hang forever, because its holder never runs again. So: use the writer if
/// its lock is free, and otherwise make a fresh, unlocked one for the same hardware.
pub fn panic_print(args: fmt::Arguments) {
    let red = vga::Attribute::new(vga::Color::White, vga::Color::Red);
    match vga::WRITER.try_lock() {
        Some(mut writer) => {
            writer.set_attribute(red);
            let _ = writer.write_fmt(args);
        }
        None => {
            // SAFETY: the holder of the lock will never run again; we only add text to the screen.
            let mut writer = unsafe { vga::Writer::new(0xB8000 as *mut u16, red) };
            let _ = writer.write_fmt(args);
        }
    }
    match serial::COM1_PORT.try_lock() {
        Some(mut port) => {
            let _ = port.write_fmt(args);
        }
        None => {
            // SAFETY: as above; the UART is already initialised, and polling it is harmless.
            let mut port = unsafe { serial::SerialPort::new(0x3F8) };
            let _ = port.write_fmt(args);
        }
    }
}

/// Print to the screen and COM1.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::console::_print(format_args!($($arg)*)) };
}

/// Print a line to the screen and COM1.
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::console::_print(format_args!("{}\n", format_args!($($arg)*))) };
}
