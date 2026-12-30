//! Reads the keyboard port: `in` from ring 3 with IOPL 0 and no I/O bitmap is a #GP, and the kernel
//! kills the program.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    let value: u8;
    // SAFETY: none needed: the CPU refuses it (#GP), which is the point.
    unsafe { core::arch::asm!("in al, 0x60", out("al") value, options(nomem, nostack)) };
    value as i32
}
