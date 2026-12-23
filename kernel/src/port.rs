//! x86 I/O ports.
//!
//! Besides memory, the x86 has a separate 64 KiB "I/O address space" reached only through the `in`
//! and `out` instructions. Old PC devices live there: the serial ports (0x3F8 for COM1), the
//! interrupt controller, the timer, the keyboard controller, QEMU's debug-exit device (0xF4).

use core::arch::asm;

/// Write one byte to an I/O port.
///
/// # Safety
/// Writing to a port can reconfigure hardware; the caller must know what the device does with it.
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: the caller guarantees the write is valid for this device.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) };
}

/// Read one byte from an I/O port.
///
/// # Safety
/// Reading can have side effects on the device (e.g. it pops a byte from a FIFO).
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: the caller guarantees the read is valid for this device.
    unsafe { asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags)) };
    value
}
