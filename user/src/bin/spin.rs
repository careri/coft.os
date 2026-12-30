//! Prints `spin: spinning until Ctrl+C`, then loops for ever without a syscall. Only Ctrl+C ends it (`spin killed: Ctrl+C`): the kernel
//! acts on the request when the next timer interrupt returns to ring 3.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    // A line to wait for: a test types Ctrl+C only once it is spinning (and its parent waits).
    user::print("spin: spinning until Ctrl+C\n");
    loop {
        core::hint::spin_loop();
    }
}
