//! Runs `cli`, a privileged instruction: in ring 3 that is a #GP, and the kernel kills the program.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    // SAFETY: none needed: the CPU refuses it (#GP), which is the point.
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) };
    0
}
