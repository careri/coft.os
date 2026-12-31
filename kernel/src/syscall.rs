//! Syscalls (steps 12, 13): `int 0x80` from ring 3.
//!
//! EAX holds the number, EBX, ECX, EDX the arguments; the result goes back in EAX: a count or
//! 0 on success, −errno on failure (as Linux). The gate is a trap gate, so a syscall runs with
//! interrupts on, as kernel code of the calling task. See `docs/kernel/syscalls.md`.
//!
//! Every user pointer is checked with `user::check_range` before it is used (writable when the
//! kernel writes there). Only the process itself changes its user mappings, and it is ended only
//! in its own task, so the pages cannot vanish between the check and the copy.

use crate::interrupts::Frame;
use crate::process::{self, FdError, Open, Status, WaitError, LINE_MAX};
use crate::ext2::{self, FsError};
use crate::user;

pub const EXIT: u32 = 0;
pub const WRITE: u32 = 1;
pub const READ: u32 = 2;
pub const OPEN: u32 = 3;
pub const CLOSE: u32 = 4;
pub const LISTDIR: u32 = 5;
pub const EXEC: u32 = 6;
pub const WAIT: u32 = 7;
pub const INTERRUPT_MODE: u32 = 8;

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

/// The most bytes one `write` or `read` takes.
pub const WRITE_MAX: u32 = 4096;
/// Copies go through a kernel buffer of this size.
const CHUNK: usize = 256;

/// Called by `interrupt_handler` for vector 0x80.
pub fn dispatch(frame: &mut Frame) {
    let (a, b, c, d, e) = (frame.ebx, frame.ecx, frame.edx, frame.esi, frame.edi);
    let result = match frame.eax {
        EXIT if frame.from_user() => user::exit(a as i32),
        WRITE => write(a, b, c),
        READ => read(a, b, c),
        OPEN => open(a, b),
        CLOSE => close(a),
        LISTDIR => listdir(a, b, c, d, e),
        EXEC => exec(a, b),
        WAIT => wait(a, b),
        INTERRUPT_MODE => interrupt_mode(a),
        _ => -ENOSYS,
    };
    frame.eax = result as u32;
}

/// Copy `length` bytes of user memory at `address` into `buffer` (at most its size): the text of
/// a path or command line. `-EFAULT` for a bad range, `too_long` if it does not fit, `-EINVAL` if
/// it is not UTF-8.
fn copy_in(address: u32, length: u32, buffer: &mut [u8], too_long: i32) -> Result<&str, i32> {
    if length as usize > buffer.len() {
        return Err(too_long);
    }
    if !user::check_range(address, length, false) {
        return Err(-EFAULT);
    }
    let length = length as usize;
    // SAFETY: checked above: present user pages that only this task can unmap.
    unsafe { core::ptr::copy_nonoverlapping(address as usize as *const u8, buffer.as_mut_ptr(), length) };
    core::str::from_utf8(&buffer[..length]).map_err(|_| -EINVAL)
}

/// Copy `bytes` out to user memory at `address`, checked writable by the caller.
fn copy_out(address: u32, bytes: &[u8]) {
    // SAFETY: the caller checked `address..+len` with `writable` set.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as usize as *mut u8, bytes.len()) };
}

/// Write `length` bytes from `buffer` to `fd`: 1 and 2 are the screen and COM1. The whole range
/// is checked first, so a bad buffer prints nothing. A program started outside a process (task 0
/// in the tests) has fd 1 and 2 too.
fn write(fd: u32, buffer: u32, length: u32) -> i32 {
    let screen = match process::fd(fd) {
        Some(Open::Screen) => true,
        Some(_) => false,
        None => fd == 1 || fd == 2,
    };
    if !screen {
        return -EBADF;
    }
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
        // SAFETY: checked above: present user pages that only this task can unmap.
        unsafe { core::ptr::copy_nonoverlapping((buffer + done) as usize as *const u8, chunk.as_mut_ptr(), size) };
        crate::console::write_bytes(&chunk[..size]);
        done += size as u32;
    }
    length as i32
}

/// Read up to `length` bytes (at most 256 a call) from `fd` into `buffer`. fd 0, the keyboard:
/// blocks until a key is there ([`crate::terminal::read`]). A file: from its offset, read from the
/// disk; 0 at the end, -EIO if the disk fails.
/// The buffer is checked writable before anything else.
fn read(fd: u32, buffer: u32, length: u32) -> i32 {
    let open = match process::fd(fd) {
        Some(open) => open,
        None if fd == 0 => Open::Keyboard, // task 0 in the tests
        None => return -EBADF,
    };
    if length > WRITE_MAX {
        return -EINVAL;
    }
    if !user::check_range(buffer, length, true) {
        return -EFAULT;
    }
    let size = (length as usize).min(CHUNK);
    match open {
        Open::Keyboard => {
            let mut chunk = [0u8; CHUNK];
            let Some(count) = crate::terminal::read(&mut chunk[..size]) else { return -EINTR };
            copy_out(buffer, &chunk[..count]);
            count as i32
        }
        Open::File { file, offset } => {
            let mut chunk = [0u8; CHUNK];
            let Ok(count) = file.read_at(offset, &mut chunk[..size]) else { return -EIO };
            copy_out(buffer, &chunk[..count]);
            process::advance(fd, count);
            count as i32
        }
        Open::Screen => -EBADF,
    }
}

/// Open the file on the disk named by `length` bytes at `path`; returns the fd.
fn open(path: u32, length: u32) -> i32 {
    let mut name = [0u8; ext2::PATH_MAX];
    let name = match copy_in(path, length, &mut name, -ENAMETOOLONG) {
        Ok(name) => name,
        Err(error) => return error,
    };
    match process::open(name) {
        Ok(fd) => fd as i32,
        Err(FdError::NotFound) => -ENOENT,
        Err(FdError::NameTooLong) => -ENAMETOOLONG,
        Err(FdError::IsADirectory) => -EISDIR,
        Err(FdError::NotAFile) => -ENXIO,
        Err(FdError::Io) => -EIO,
        Err(FdError::TooMany) => -EMFILE,
        Err(FdError::BadFd) => -EBADF,
    }
}

fn close(fd: u32) -> i32 {
    match process::close(fd) {
        Ok(()) => 0,
        Err(_) => -EBADF,
    }
}

/// The errno for a file system error.
fn fs_errno(error: FsError) -> i32 {
    match error {
        FsError::NotFound | FsError::NotMounted => -ENOENT,
        FsError::NotADirectory => -ENOTDIR,
        FsError::NameTooLong => -ENAMETOOLONG,
        FsError::TooBig | FsError::Damaged | FsError::Disk(_) => -EIO,
    }
}

/// Entry `index` (without `.` and `..`) of the directory named by `length` bytes at `path`: its
/// name copied to `buffer` (`size` bytes); returns the name's length, 0 past the last entry.
fn listdir(path: u32, length: u32, index: u32, buffer: u32, size: u32) -> i32 {
    let mut text = [0u8; ext2::PATH_MAX];
    let path = match copy_in(path, length, &mut text, -ENAMETOOLONG) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let dir = match ext2::lookup(path) {
        Ok(inode) if inode.is_dir() => inode,
        Ok(_) => return -ENOTDIR,
        Err(error) => return fs_errno(error),
    };
    let mut name = [0u8; ext2::NAME_MAX];
    let length = match ext2::entry_at(&dir, index as usize, &mut name) {
        Ok(Some((length, _))) => length,
        Ok(None) => return 0,
        Err(error) => return fs_errno(error),
    };
    if length > size as usize {
        return -EINVAL;
    }
    if !user::check_range(buffer, length as u32, true) {
        return -EFAULT;
    }
    copy_out(buffer, &name[..length]);
    length as i32
}

/// Start the command line at `line` (program name, then its arguments) as a child; returns its pid.
fn exec(line: u32, length: u32) -> i32 {
    let mut text = [0u8; LINE_MAX];
    let text = match copy_in(line, length, &mut text, -EINVAL) {
        Ok(text) => text,
        Err(error) => return error,
    };
    match user::exec(text) {
        Ok(pid) => pid as i32,
        Err(process::SpawnError::NotFound) => -ENOENT,
        Err(process::SpawnError::NotElf(_)) => -ENOEXEC,
        Err(process::SpawnError::Fs(_)) => -EIO,
        Err(process::SpawnError::NameTooLong) => -ENAMETOOLONG,
        Err(process::SpawnError::NotAFile) => -ENOEXEC,
        Err(process::SpawnError::BadLine) => -EINVAL,
        Err(process::SpawnError::TableFull | process::SpawnError::Task(crate::tasks::SpawnError::TooManyTasks)) => -EAGAIN,
        Err(process::SpawnError::OutOfMemory | process::SpawnError::Task(crate::tasks::SpawnError::OutOfMemory)) => -ENOMEM,
    }
}

/// Wait for child `pid` to end; its status goes to the word at `status`. Returns 0 if it exited
/// (the word: its code), 1 if it was killed (the word: the exception number, 0 for Ctrl+C).
fn wait(pid: u32, status: u32) -> i32 {
    if !user::check_range(status, 4, true) {
        return -EFAULT;
    }
    let (result, word) = match process::wait(pid) {
        Ok(Status::Exited(code)) => (0, code as u32),
        Ok(Status::Killed(vector)) => (1, vector),
        Err(WaitError::NotAChild) => return -ECHILD,
        Err(WaitError::Interrupted) => return -EINTR,
    };
    copy_out(status, &word.to_le_bytes());
    result
}

/// What Ctrl+C does to the caller: 0 ends it (the default), 1 gives it the byte 0x03 on fd 0.
fn interrupt_mode(mode: u32) -> i32 {
    let mode = match mode {
        0 => process::Mode::Kill,
        1 => process::Mode::Byte,
        _ => return -EINVAL,
    };
    process::set_mode(mode);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(eax: u32, ebx: u32, ecx: u32, edx: u32) -> Frame {
        // SAFETY: Frame is plain integers; all zero is a valid ring 0 frame.
        let mut frame: Frame = unsafe { core::mem::zeroed() };
        frame.eax = eax;
        frame.ebx = ebx;
        frame.ecx = ecx;
        frame.edx = edx;
        frame.cs = crate::gdt::KERNEL_CODE as u32;
        frame
    }

    fn call(eax: u32, ebx: u32, ecx: u32, edx: u32) -> i32 {
        let mut fake = frame(eax, ebx, ecx, edx);
        dispatch(&mut fake);
        fake.eax as i32
    }

    /// A syscall with five arguments (EBX, ECX, EDX, ESI, EDI).
    fn call5(eax: u32, ebx: u32, ecx: u32, edx: u32, esi: u32, edi: u32) -> i32 {
        let mut fake = frame(eax, ebx, ecx, edx);
        fake.esi = esi;
        fake.edi = edi;
        dispatch(&mut fake);
        fake.eax as i32
    }

    #[test_case]
    fn an_unknown_syscall_is_enosys() {
        assert_eq!(call(99, 0, 0, 0), -ENOSYS);
        assert_eq!(call(EXIT, 0, 0, 0), -ENOSYS, "exit from ring 0");
    }

    #[test_case]
    fn write_checks_its_arguments() {
        assert_eq!(call(WRITE, 1, 0x0040_0000, WRITE_MAX + 1), -EINVAL);
        assert_eq!(call(WRITE, 1, 0xC010_0000, 16), -EFAULT);
        assert_eq!(call(WRITE, 1, 0xC010_0000, 0), 0);
        assert_eq!(call(WRITE, 0, 0xC010_0000, 0), -EBADF, "fd 0 is the keyboard");
        assert_eq!(call(WRITE, 3, 0xC010_0000, 0), -EBADF);
    }

    #[test_case]
    fn the_other_syscalls_check_their_arguments() {
        assert_eq!(call(READ, 3, 0, 0), -EBADF, "task 0 has no open files");
        assert_eq!(call(READ, 0, 0xC010_0000, 1), -EFAULT, "checked before blocking");
        assert_eq!(call(OPEN, 0xC010_0000, 5, 0), -EFAULT);
        assert_eq!(call(OPEN, 0, ext2::PATH_MAX as u32 + 1, 0), -ENAMETOOLONG);
        assert_eq!(call(CLOSE, 0, 0, 0), -EBADF);
        // listdir(path, length, index, buffer, size): task 0 has no user memory for a path, so
        // only the checks before the lookup; the rest through `ls` (user.rs).
        assert_eq!(call5(LISTDIR, 0xC010_0000, 1, 0, 0, 32), -EFAULT, "the path");
        assert_eq!(call5(LISTDIR, 0, ext2::PATH_MAX as u32 + 1, 0, 0, 32), -ENAMETOOLONG);
        assert_eq!(call5(LISTDIR, 0, 0, 0, 0, 32), -ENOENT, "an empty path");
        assert_eq!(call(EXEC, 0xC010_0000, 5, 0), -EFAULT);
        assert_eq!(call(EXEC, 0, LINE_MAX as u32 + 1, 0), -EINVAL);
        assert_eq!(call(WAIT, 1, 0xC010_0000, 0), -EFAULT);
    }

    #[test_case]
    fn interrupt_mode_checks_its_argument() {
        assert_eq!(call(INTERRUPT_MODE, 2, 0, 0), -EINVAL);
        assert_eq!(call(INTERRUPT_MODE, u32::MAX, 0, 0), -EINVAL);
        assert_eq!(call(INTERRUPT_MODE, 0, 0, 0), 0, "task 0 is not a process: nothing to set");
    }
}
