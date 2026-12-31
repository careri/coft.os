//! The user-program library (steps 12, 13): syscalls and the program entry.
//!
//! A user program runs in ring 3. It cannot touch kernel memory or run privileged instructions; it
//! asks the kernel with `int 0x80`: the syscall number in EAX, arguments in EBX, ECX, EDX, the
//! result back in EAX (≥ 0, or a negative error number).
//!
//! Each program is a binary in `src/bin/` that names its `main(args: &str) -> i32` with
//! [`entry!`].

#![no_std]

use core::arch::asm;
use core::panic::PanicInfo;

/// Syscall numbers (the kernel's `syscall.rs`).
pub const EXIT: u32 = 0;
pub const WRITE: u32 = 1;
pub const READ: u32 = 2;
pub const OPEN: u32 = 3;
pub const CLOSE: u32 = 4;
pub const LISTDIR: u32 = 5;
pub const EXEC: u32 = 6;
pub const WAIT: u32 = 7;
pub const INTERRUPT_MODE: u32 = 8;

/// Error numbers, returned negated.
pub const ENOENT: i32 = 2;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const ENXIO: i32 = 6;
pub const ENOEXEC: i32 = 8;
pub const EBADF: i32 = 9;
pub const ECHILD: i32 = 10;
pub const EAGAIN: i32 = 11;
pub const ENOMEM: i32 = 12;
pub const EFAULT: i32 = 14;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;
pub const ENAMETOOLONG: i32 = 36;
pub const ENOSYS: i32 = 38;

/// The fds every program starts with.
pub const STDIN: u32 = 0;
pub const STDOUT: u32 = 1;
pub const STDERR: u32 = 2;

/// The longest path the kernel takes, in bytes.
pub const PATH_MAX: usize = 255;
/// The longest name in a directory, in bytes.
pub const NAME_MAX: usize = 255;

/// A syscall with up to three arguments.
///
/// # Safety
/// Pointer arguments must be valid for what the syscall does with them; the kernel checks them
/// too, so a bad one gives `-EFAULT`, never a kernel crash.
pub unsafe fn syscall(number: u32, a: u32, b: u32, c: u32) -> i32 {
    let result: i32;
    unsafe {
        asm!("int 0x80", inlateout("eax") number => result, in("ebx") a, in("ecx") b, in("edx") c,
             options(nostack));
    }
    result
}

/// A syscall with five arguments (EBX, ECX, EDX, ESI, EDI).
///
/// # Safety
/// As [`syscall`].
pub unsafe fn syscall5(number: u32, a: u32, b: u32, c: u32, d: u32, e: u32) -> i32 {
    let result: i32;
    // ESI cannot be named as an operand on x86 in Rust's asm (LLVM may use it), so it is swapped in.
    unsafe {
        asm!("xchg esi, {d}", "int 0x80", "xchg esi, {d}", d = inout(reg) d => _,
             inlateout("eax") number => result, in("ebx") a, in("ecx") b, in("edx") c, in("edi") e,
             options(nostack));
    }
    result
}

/// End the program with `code`.
pub fn exit(code: i32) -> ! {
    // SAFETY: the kernel ends the program; nothing after `int 0x80` runs.
    unsafe { asm!("int 0x80", in("eax") EXIT, in("ebx") code, options(noreturn, nostack)) }
}

/// Write `bytes` to `fd` (1 and 2: the screen and COM1). Returns the count, or a negative error.
pub fn write(fd: u32, bytes: &[u8]) -> i32 {
    // SAFETY: `bytes` is this program's own memory.
    unsafe { write_raw(fd, bytes.as_ptr(), bytes.len()) }
}

/// Write `text` to fd 1.
pub fn print(text: &str) -> i32 {
    write(STDOUT, text.as_bytes())
}

/// `write` with any pointer: the kernel checks it (a bad one gives `-EFAULT`).
///
/// # Safety
/// None for the program: the kernel only reads. Unsafe because the pointer is not a Rust reference.
pub unsafe fn write_raw(fd: u32, pointer: *const u8, length: usize) -> i32 {
    unsafe { syscall(WRITE, fd, pointer as u32, length as u32) }
}

/// Read up to `buffer.len()` bytes from `fd` (0: the keyboard, which waits for a key; a file:
/// 0 at its end). Returns the count, or a negative error.
pub fn read(fd: u32, buffer: &mut [u8]) -> i32 {
    // SAFETY: `buffer` is this program's own memory; the kernel writes at most its length.
    unsafe { syscall(READ, fd, buffer.as_mut_ptr() as u32, buffer.len() as u32) }
}

/// Open the file `name` on the disk for reading. Returns the fd, or a negative error.
pub fn open(name: &str) -> i32 {
    // SAFETY: `name` is this program's own memory; the kernel only reads it.
    unsafe { syscall(OPEN, name.as_ptr() as u32, name.len() as u32, 0) }
}

/// Close `fd`. Returns 0, or a negative error.
pub fn close(fd: u32) -> i32 {
    // SAFETY: no pointer.
    unsafe { syscall(CLOSE, fd, 0, 0) }
}

/// The name of entry `index` of the directory `path` (without `.` and `..`), into `buffer`.
/// Returns its length, 0 past the last entry, or a negative error (`-ENOTDIR`, `-ENOENT`, …).
pub fn listdir(path: &str, index: u32, buffer: &mut [u8]) -> i32 {
    // SAFETY: `path` and `buffer` are this program's own memory; the kernel reads the one and
    // writes at most the length of the other.
    unsafe {
        syscall5(LISTDIR, path.as_ptr() as u32, path.len() as u32, index, buffer.as_mut_ptr() as u32,
                 buffer.len() as u32)
    }
}

/// Start `line` (a program name, then its arguments) as a child process. Returns its pid, or a
/// negative error.
pub fn exec(line: &str) -> i32 {
    // SAFETY: `line` is this program's own memory; the kernel only reads it.
    unsafe { syscall(EXEC, line.as_ptr() as u32, line.len() as u32, 0) }
}

/// How a child ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// `exit` with this code.
    Exited(i32),
    /// Killed by this CPU exception (0: Ctrl+C).
    Killed(u32),
}

/// Wait until child `pid` has ended. `Err` holds the negative error.
pub fn wait(pid: u32) -> Result<Status, i32> {
    let mut word: u32 = 0;
    // SAFETY: `word` is this program's own memory; the kernel writes 4 bytes there.
    let result = unsafe { syscall(WAIT, pid, &raw mut word as u32, 0) };
    match result {
        0 => Ok(Status::Exited(word as i32)),
        1 => Ok(Status::Killed(word)),
        error => Err(error),
    }
}

/// [`interrupt_mode`]: Ctrl+C ends the program (the default).
pub const MODE_KILL: u32 = 0;
/// [`interrupt_mode`]: Ctrl+C reaches the program as the byte 0x03 on fd 0 instead.
pub const MODE_BYTE: u32 = 1;

/// What Ctrl+C does to this program: [`MODE_KILL`] or [`MODE_BYTE`]. Returns 0, or `-EINVAL`.
pub fn interrupt_mode(mode: u32) -> i32 {
    // SAFETY: no pointer.
    unsafe { syscall(INTERRUPT_MODE, mode, 0, 0) }
}

/// Write `number` in decimal to fd 1.
pub fn print_number(number: i32) {
    let mut digits = [0u8; 11];
    let mut at = digits.len();
    let mut rest = number.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if number < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    write(STDOUT, &digits[at..]);
}

/// The arguments in a command line: everything after the program name, without leading spaces.
pub fn arguments(line: &str) -> &str {
    let line = line.trim_start_matches(' ');
    match line.find(' ') {
        Some(space) => line[space..].trim_start_matches(' '),
        None => "",
    }
}

/// Define the program's entry point, `_start`, which calls `$main` with the arguments and exits
/// with its result. The kernel puts the command line on the stack and passes its address and
/// length as `_start`'s two cdecl arguments.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn _start(line: *const u8, length: usize) -> ! {
            // SAFETY: the kernel copied `length` bytes of command line to `line`, on this stack.
            let bytes = unsafe { core::slice::from_raw_parts(line, length) };
            let args = $crate::arguments(core::str::from_utf8(bytes).unwrap_or(""));
            let code: i32 = $main(args);
            $crate::exit(code)
        }
    };
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    exit(-1)
}
