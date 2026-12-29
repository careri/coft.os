//! `print!` and `println!`: write to the screen and to COM1 at once.
//!
//! The screen is what a person watching QEMU sees; COM1 is what ends up in the terminal and in test
//! logs. Normal kernel messages go to both. `serial_println!` (in `serial`) writes to COM1 only.

use core::fmt::{self, Write};

use crate::{serial, vga};

/// Used by `print!`; not meant to be called directly.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    {
        let mut screen = vga::WRITER.lock();
        let _ = screen.write_fmt(args);
        screen.update_cursor();
    }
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
            // SAFETY: we are panicking; the holder of the lock will never run again.
            let mut writer = unsafe { vga::Writer::for_panic(red) };
            let _ = writer.write_fmt(args);
        }
    }
    match serial::COM1_PORT.try_lock() {
        Some(mut port) => {
            let _ = port.write_fmt(args);
        }
        None => {
            // SAFETY: as above; `kmain` initialised the UART before anything could lock it.
            let mut port = unsafe { serial::SerialPort::for_panic() };
            let _ = port.write_fmt(args);
        }
    }
}

/// Raw bytes on both outputs: a user program's `write` (step 12). Bytes outside printable ASCII
/// show as a block on screen; COM1 gets "\r\n" for "\n", as `print!` gives it.
pub fn write_bytes(bytes: &[u8]) {
    {
        let mut screen = vga::WRITER.lock();
        for &byte in bytes {
            screen.write_byte(byte);
        }
        screen.update_cursor();
    }
    let mut port = serial::COM1_PORT.lock();
    for &byte in bytes {
        if byte == b'\n' {
            port.write_byte(b'\r');
        }
        port.write_byte(byte);
    }
}

/// Erase the character left of the cursor on both outputs: the command line's Backspace.
pub fn erase() {
    {
        let mut screen = vga::WRITER.lock();
        screen.write_byte(0x08); // one cell back, blanked
        screen.update_cursor();
    }
    let _ = serial::COM1_PORT.lock().write_str("\x08 \x08"); // back, blank, back: what a terminal expects
}

/// `print!` as a `fmt::Write`, for code that writes to "some output" (the commands).
pub struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        _print(format_args!("{text}"));
        Ok(())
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
