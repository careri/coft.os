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

/// Read `buffer.len() / 2` 16-bit values from an I/O port into `buffer` (`rep insw`), each in
/// little-endian order: how an ATA sector's 256 16-bit values come in (step 13f). Bytes, not `u16`s, so a
/// sector lands where it is wanted with no copy: in the debug build a copy loop over 512 bytes
/// cost far more than the reads themselves.
///
/// # Safety
/// As [`inb`]: each read pops a 16-bit value from the device.
pub unsafe fn insw(port: u16, buffer: &mut [u8]) {
    debug_assert!(buffer.len() % 2 == 0, "insw: an odd number of bytes");
    // SAFETY: the caller guarantees the reads are valid for this device; `rep insw` writes `ECX`
    // 16-bit values to ES:EDI, inside the buffer (x86 allows unaligned ones). DF is clear (the ABI says
    // so at every call).
    unsafe {
        asm!("rep insw", in("dx") port, inout("edi") buffer.as_mut_ptr() => _, inout("ecx") buffer.len() / 2 => _,
             options(nostack, preserves_flags));
    }
}

/// Write `buffer.len() / 2` 16-bit values from `buffer` to an I/O port (`rep outsw`), each in
/// little-endian order: how an ATA sector goes out (step 17). The mirror of [`insw`].
///
/// # Safety
/// As [`outb`]: each write hands a 16-bit value to the device.
pub unsafe fn outsw(port: u16, buffer: &[u8]) {
    debug_assert!(buffer.len() % 2 == 0, "outsw: an odd number of bytes");
    // SAFETY: the caller guarantees the writes are valid for this device; `rep outsw` reads `ECX`
    // 16-bit values from DS:ESI, inside the buffer. DF is clear (the ABI says so at every call).
    // LLVM keeps ESI for itself on i386, so it cannot be an operand: the pointer comes in another
    // register, is swapped into ESI, and ESI's own value is put back after.
    unsafe {
        asm!("xchg esi, {source}", "rep outsw", "mov esi, {source}",
             source = inout(reg) buffer.as_ptr() => _, in("dx") port, inout("ecx") buffer.len() / 2 => _,
             options(nostack, preserves_flags, readonly));
    }
}
