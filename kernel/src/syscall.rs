//! Syscalls (steps 12, 13): `int 0x80` from ring 3.
//!
//! EAX holds the number, EBX, ECX, EDX the arguments; the result goes back in EAX: a count or
//! 0 on success, −errno on failure (as Linux). The gate is a trap gate, so a syscall runs with
//! interrupts on, as kernel code of the calling task. See `docs/kernel/user-mode.md`.

use crate::interrupts::Frame;
use crate::user;

pub const EXIT: u32 = 0;
pub const WRITE: u32 = 1;
pub const READ: u32 = 2;

pub const EBADF: i32 = 9;
pub const EFAULT: i32 = 14;
pub const EINVAL: i32 = 22;
pub const ENOSYS: i32 = 38;

/// The most bytes one `write` takes.
pub const WRITE_MAX: u32 = 4096;
/// `write` copies through a kernel buffer of this size.
const CHUNK: usize = 256;

/// Called by `interrupt_handler` for vector 0x80.
pub fn dispatch(frame: &mut Frame) {
    let result = match frame.eax {
        EXIT if frame.from_user() => user::exit(frame.ebx as i32),
        WRITE => write(frame.ebx, frame.ecx),
        READ => read(frame.ebx, frame.ecx, frame.edx),
        _ => -ENOSYS,
    };
    frame.eax = result as u32;
}

/// Print `length` bytes from `buffer` to the screen and COM1. The whole range is checked first,
/// so a bad buffer prints nothing.
fn write(buffer: u32, length: u32) -> i32 {
    if length > WRITE_MAX {
        return -EINVAL;
    }
    if !user::check_range(buffer, length, false) {
        return -EFAULT;
    }
    let mut chunk = [0u8; CHUNK];
    let mut done = 0;
    while done < length {
        let size = (length - done).min(CHUNK as u32) as usize;
        // SAFETY: checked above: present user pages, and nothing unmaps them meanwhile (one
        // shared page directory, and only this task's `exit` frees them).
        unsafe { core::ptr::copy_nonoverlapping((buffer + done) as usize as *const u8, chunk.as_mut_ptr(), size) };
        crate::console::write_bytes(&chunk[..size]);
        done += size as u32;
    }
    length as i32
}

/// Read up to `length` bytes from `fd` into `buffer`. fd 0, the keyboard (step 13): blocks until a
/// key is there ([`crate::terminal::read`]). The buffer is checked writable before blocking.
fn read(fd: u32, buffer: u32, length: u32) -> i32 {
    if fd != 0 {
        return -EBADF;
    }
    if length > WRITE_MAX {
        return -EINVAL;
    }
    if !user::check_range(buffer, length, true) {
        return -EFAULT;
    }
    let mut chunk = [0u8; CHUNK];
    let size = (length as usize).min(CHUNK);
    let count = crate::terminal::read(&mut chunk[..size]);
    // SAFETY: checked above: present, writable user pages, which only this task can unmap.
    unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), buffer as usize as *mut u8, count) };
    count as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(eax: u32, ebx: u32, ecx: u32) -> Frame {
        // SAFETY: Frame is plain integers; all zero is a valid ring 0 frame.
        let mut frame: Frame = unsafe { core::mem::zeroed() };
        frame.eax = eax;
        frame.ebx = ebx;
        frame.ecx = ecx;
        frame.cs = crate::gdt::KERNEL_CODE as u32;
        frame
    }

    #[test_case]
    fn an_unknown_syscall_is_enosys() {
        let mut fake = frame(99, 0, 0);
        dispatch(&mut fake);
        assert_eq!(fake.eax as i32, -ENOSYS);
        let mut exit = frame(EXIT, 0, 0);
        dispatch(&mut exit);
        assert_eq!(exit.eax as i32, -ENOSYS, "exit from ring 0");
    }

    #[test_case]
    fn write_checks_its_arguments() {
        let mut long = frame(WRITE, 0x0040_0000, WRITE_MAX + 1);
        dispatch(&mut long);
        assert_eq!(long.eax as i32, -EINVAL);
        let mut kernel = frame(WRITE, 0xC010_0000, 16);
        dispatch(&mut kernel);
        assert_eq!(kernel.eax as i32, -EFAULT);
        let mut empty = frame(WRITE, 0xC010_0000, 0);
        dispatch(&mut empty);
        assert_eq!(empty.eax, 0);
    }
}
