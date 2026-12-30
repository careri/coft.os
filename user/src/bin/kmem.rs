//! Reads a byte of kernel memory: its page has no U/S bit, so the CPU raises a page fault, and the
//! kernel kills the program.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    // SAFETY: none needed: the CPU refuses it (#PF), which is the point.
    unsafe { core::ptr::read_volatile(0xC010_0000 as *const u8) as i32 }
}
