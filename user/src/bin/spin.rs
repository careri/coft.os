//! Loops for ever without a syscall. Only Ctrl+C ends it (`spin killed: Ctrl+C`): the kernel
//! acts on the request when the next timer interrupt returns to ring 3.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    loop {
        core::hint::spin_loop();
    }
}
