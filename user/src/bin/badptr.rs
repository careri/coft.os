//! Asks the kernel to print 16 bytes of kernel memory: `write` refuses with -EFAULT (-14), and the
//! program exits with that.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    // SAFETY: only a pointer for the kernel to check; nothing here reads it.
    unsafe { user::write_raw(user::STDOUT, 0xC010_0000 as *const u8, 16) }
}
