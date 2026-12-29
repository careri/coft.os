//! The user-program library (step 12): syscalls and the program entry.
//!
//! A user program runs in ring 3. It cannot touch kernel memory or run privileged instructions; it
//! asks the kernel with `int 0x80`: the syscall number in EAX, arguments in EBX, ECX, EDX, the
//! result back in EAX (≥ 0, or a negative error number).
//!
//! Each program is a binary in `src/bin/` that names its `main` with [`entry!`].

#![no_std]

use core::arch::asm;
use core::panic::PanicInfo;

/// Syscall numbers (the kernel's `syscall.rs`).
pub const EXIT: u32 = 0;
pub const WRITE: u32 = 1;

/// Error numbers, returned negated.
pub const EFAULT: i32 = 14;
pub const EINVAL: i32 = 22;
pub const ENOSYS: i32 = 38;

/// End the program with `code`.
pub fn exit(code: i32) -> ! {
    // SAFETY: the kernel ends the program; nothing after `int 0x80` runs.
    unsafe { asm!("int 0x80", in("eax") EXIT, in("ebx") code, options(noreturn, nostack)) }
}

/// Print `text` on the screen and COM1. Returns the bytes printed, or a negative error.
pub fn write(text: &[u8]) -> i32 {
    // SAFETY: `text` is this program's own memory.
    unsafe { write_raw(text.as_ptr(), text.len()) }
}

/// `write` with any pointer: the kernel checks it (a bad one gives `-EFAULT`).
///
/// # Safety
/// None for the program: the kernel only reads. Unsafe because the pointer is not a Rust reference.
pub unsafe fn write_raw(pointer: *const u8, length: usize) -> i32 {
    let result: i32;
    unsafe {
        asm!("int 0x80", inlateout("eax") WRITE => result, in("ebx") pointer, in("ecx") length,
             options(nostack, readonly));
    }
    result
}

/// Define the program's entry point, `_start`, which calls `$main` and exits with its result.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn _start() -> ! {
            let code: i32 = $main();
            $crate::exit(code)
        }
    };
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    exit(-1)
}
