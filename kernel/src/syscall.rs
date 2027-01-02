//! Syscalls (steps 12, 13, 16, 17): `int 0x80` from ring 3.
//!
//! EAX holds the number, EBX, ECX, EDX the arguments; the result goes back in EAX: a count or
//! 0 on success, −errno on failure (as Linux). The gate is a trap gate, so a syscall runs with
//! interrupts on, as kernel code of the calling task. See `docs/kernel/syscalls.md`.
//!
//! Every user pointer is checked with `user::check_range` before it is used (writable when the
//! kernel writes there). Only the process itself changes its user mappings, and it is ended only
//! in its own task, so the pages cannot vanish between the check and the copy.

use crate::interrupts::Frame;
use crate::process::{self, FdError, Open, SeekError, Status, WaitError, LINE_MAX};
use crate::ext2::{self, FsError, Inode};
use crate::user;

pub const EXIT: u32 = 0;
pub const WRITE: u32 = 1;
pub const READ: u32 = 2;
pub const OPEN: u32 = 3;
pub const CLOSE: u32 = 4;
// 5 was `listdir` (step 15), replaced by `getdents`: free, −ENOSYS.
pub const EXEC: u32 = 6;
pub const WAIT: u32 = 7;
pub const INTERRUPT_MODE: u32 = 8;
pub const CHDIR: u32 = 9;
pub const GETCWD: u32 = 10;
pub const GETDENTS: u32 = 11;
pub const STAT: u32 = 12;
pub const FSTAT: u32 = 13;
pub const LSEEK: u32 = 14;
pub const UNLINK: u32 = 15;
pub const MKDIR: u32 = 16;
pub const RMDIR: u32 = 17;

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
pub const EBUSY: i32 = 16;
pub const EEXIST: i32 = 17;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;
pub const EFBIG: i32 = 27;
pub const ENOSPC: i32 = 28;
pub const ESPIPE: i32 = 29;
pub const EROFS: i32 = 30;
pub const EMLINK: i32 = 31;
pub const ERANGE: i32 = 34;
pub const ENAMETOOLONG: i32 = 36;
pub const ENOSYS: i32 = 38;
pub const ENOTEMPTY: i32 = 39;
pub const EOVERFLOW: i32 = 75;

/// The most bytes one `write` or `read` takes.
pub const WRITE_MAX: u32 = 4096;
/// Copies go through a kernel buffer of this size.
const CHUNK: usize = 256;

/// Called by `interrupt_handler` for vector 0x80.
pub fn dispatch(frame: &mut Frame) {
    let (a, b, c) = (frame.ebx, frame.ecx, frame.edx);
    let result = match frame.eax {
        EXIT if frame.from_user() => user::exit(a as i32),
        WRITE => write(a, b, c),
        READ => read(a, b, c),
        OPEN => open(a, b, c),
        CLOSE => close(a),
        EXEC => exec(a, b),
        WAIT => wait(a, b),
        INTERRUPT_MODE => interrupt_mode(a),
        CHDIR => chdir(a, b),
        GETCWD => getcwd(a, b),
        GETDENTS => getdents(a, b, c),
        STAT => stat(a, b, c),
        FSTAT => fstat(a, b),
        LSEEK => lseek(a, b as i32, c),
        UNLINK => path_call(a, b, process::unlink),
        MKDIR => path_call(a, b, process::mkdir),
        RMDIR => path_call(a, b, process::rmdir),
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

/// Write `length` bytes from `buffer` to `fd`: 1 and 2 are the screen and COM1; a file opened for
/// writing gets them at its offset (at its end with `O_APPEND`), and the offset moves past them.
/// The whole range is checked first, so a bad buffer writes nothing. A program started outside a
/// process (task 0 in the tests) has fd 1 and 2 too.
fn write(fd: u32, buffer: u32, length: u32) -> i32 {
    let file = match process::fd(fd) {
        Some(Open::Screen) => None,
        Some(Open::File { inode, offset, flags }) if process::writable(flags) => Some((inode, offset, flags)),
        Some(_) => return -EBADF,
        None if fd == 1 || fd == 2 => None,
        None => return -EBADF,
    };
    if length > WRITE_MAX {
        return -EINVAL;
    }
    if !user::check_range(buffer, length, false) {
        return -EFAULT;
    }
    let mut chunk = [0u8; CHUNK];
    let mut done = 0;
    let mut at = file.map_or(0, |(_, offset, _)| offset);
    while done < length {
        let size = (length - done).min(CHUNK as u32) as usize;
        // SAFETY: checked above: present user pages that only this task can unmap.
        unsafe { core::ptr::copy_nonoverlapping((buffer + done) as usize as *const u8, chunk.as_mut_ptr(), size) };
        let Some((inode, _, flags)) = file else {
            crate::console::write_bytes(&chunk[..size]);
            done += size as u32;
            continue;
        };
        match ext2::write_file(inode, at, flags & process::O_APPEND != 0, &chunk[..size]) {
            Ok((count, end)) => {
                done += count as u32;
                at = end;
                process::set_offset(fd, at);
                if count < size {
                    break; // the disk is full: a short write
                }
            }
            Err(error) if done == 0 => return fs_errno(error),
            Err(_) => break,
        }
    }
    done as i32
}

/// Read up to `length` bytes (at most 256 a call) from `fd` into `buffer`. fd 0, the keyboard:
/// blocks until a key is there ([`crate::terminal::read`]). A file: from its offset, read from the
/// disk; 0 at the end, -EIO if the disk fails. A directory: −EISDIR (`getdents` reads those).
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
        Open::File { flags, .. } if flags & process::O_ACCMODE == process::O_WRONLY => -EBADF,
        Open::File { inode, offset, .. } => {
            let mut chunk = [0u8; CHUNK];
            let count = match ext2::read_file(inode, offset, &mut chunk[..size]) {
                Ok(count) => count,
                Err(error) => return fs_errno(error),
            };
            copy_out(buffer, &chunk[..count]);
            process::advance(fd, count);
            count as i32
        }
        Open::Screen => -EBADF,
    }
}

/// Open the file or directory named by `length` bytes at `path` (from the cwd if relative) with
/// `flags` (`process::O_*`); returns the fd.
fn open(path: u32, length: u32, flags: u32) -> i32 {
    let mut name = [0u8; ext2::PATH_MAX];
    let name = match copy_in(path, length, &mut name, -ENAMETOOLONG) {
        Ok(name) => name,
        Err(error) => return error,
    };
    match process::open(name, flags) {
        Ok(fd) => fd as i32,
        Err(FdError::Fs(error)) => fs_errno(error),
        Err(FdError::NotAFile) => -ENXIO,
        Err(FdError::ReadOnly) => -EROFS,
        Err(FdError::BadFlags) => -EINVAL,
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
        FsError::BadOffset | FsError::TooSmall | FsError::Invalid => -EINVAL,
        FsError::TooBig => -EFBIG,
        FsError::Damaged | FsError::Disk(_) => -EIO,
        FsError::NoSpace => -ENOSPC,
        FsError::Exists => -EEXIST,
        FsError::NotEmpty => -ENOTEMPTY,
        FsError::IsADirectory => -EISDIR,
        FsError::Busy => -EBUSY,
        FsError::TooManyLinks => -EMLINK,
    }
}

/// `unlink`, `mkdir`, `rmdir` (step 17): a path of `length` bytes at `path`, then `call` on it;
/// 0 or the errno.
fn path_call(path: u32, length: u32, call: fn(&str) -> Result<(), FsError>) -> i32 {
    let mut text = [0u8; ext2::PATH_MAX];
    let path = match copy_in(path, length, &mut text, -ENAMETOOLONG) {
        Ok(path) => path,
        Err(error) => return error,
    };
    match call(path) {
        Ok(()) => 0,
        Err(error) => fs_errno(error),
    }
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
        Err(process::SpawnError::NotADirectory) => -ENOTDIR,
        Err(process::SpawnError::NotElf(_)) => -ENOEXEC,
        Err(process::SpawnError::Fs(_)) => -EIO,
        Err(process::SpawnError::NameTooLong) => -ENAMETOOLONG,
        Err(process::SpawnError::NotAFile) => -ENOEXEC,
        Err(process::SpawnError::BadLine) => -EINVAL,
        Err(process::SpawnError::TableFull | process::SpawnError::Task(crate::tasks::SpawnError::TooManyTasks)) => -EAGAIN,
        Err(process::SpawnError::OutOfMemory | process::SpawnError::Task(crate::tasks::SpawnError::OutOfMemory)) => -ENOMEM,
    }
}

/// Wait for child `pid` to end; its status goes to the 32-bit value at `status`. Returns 0 if it
/// exited (the value: its code), 1 if it was killed (the value: the exception number, 0 for Ctrl+C).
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

/// Make the directory named by `length` bytes at `path` the caller's cwd.
fn chdir(path: u32, length: u32) -> i32 {
    let mut text = [0u8; ext2::PATH_MAX];
    let path = match copy_in(path, length, &mut text, -ENAMETOOLONG) {
        Ok(path) => path,
        Err(error) => return error,
    };
    match process::chdir(path) {
        Ok(()) => 0,
        Err(error) => fs_errno(error),
    }
}

/// Copy the cwd's text (no NUL) to `buffer` (`size` bytes); returns its length. −ERANGE if it
/// does not fit, and nothing is written.
fn getcwd(buffer: u32, size: u32) -> i32 {
    let mut text = [0u8; ext2::PATH_MAX];
    let length = process::cwd(&mut text);
    if length > size as usize {
        return -ERANGE;
    }
    if !user::check_range(buffer, length as u32, true) {
        return -EFAULT;
    }
    copy_out(buffer, &text[..length]);
    length as i32
}

/// Records of the directory open as `fd` (`ext2::dirent_record`) into `buffer`, from the fd's
/// offset, as many as fit in `size` bytes (at most [`WRITE_MAX`]); returns the bytes, 0 at the end.
/// One record at a time is built on the stack and copied out; the range is checked first.
fn getdents(fd: u32, buffer: u32, size: u32) -> i32 {
    let (dir, offset) = match process::fd(fd) {
        Some(Open::File { inode, offset, .. }) => (inode, offset),
        Some(_) => return -ENOTDIR,
        None if fd <= 2 => return -ENOTDIR, // task 0 in the tests
        None => return -EBADF,
    };
    let room = size.min(WRITE_MAX);
    if !user::check_range(buffer, room, true) {
        return -EFAULT;
    }
    let mut at = buffer;
    let result = ext2::dirents_at(dir, offset as u32, room as usize, |record| {
        copy_out(at, record);
        at += record.len() as u32;
    });
    match result {
        Ok((used, end)) => {
            process::set_offset(fd, end as usize);
            used as i32
        }
        Err(error) => fs_errno(error),
    }
}

/// The `struct stat` of fd 0–2: a character device, size 0, inode 0.
fn device_stat() -> [u8; ext2::STAT_SIZE] {
    let device = Inode { number: 0, mode: ext2::TYPE_CHAR | 0o620, uid: 0, gid: 0, size: 0, links: 1, sectors: 0,
                         atime: 0, mtime: 0, ctime: 0, dtime: 0, blocks: [0; 15] };
    ext2::stat_bytes(&device)
}

/// `struct stat` (`ext2::stat_bytes`) of the file named by `length` bytes at `path` to `buffer`.
/// The buffer is checked before the disk is read. A symlink or device gives its own inode.
fn stat(path: u32, length: u32, buffer: u32) -> i32 {
    if !user::check_range(buffer, ext2::STAT_SIZE as u32, true) {
        return -EFAULT;
    }
    let mut text = [0u8; ext2::PATH_MAX];
    let path = match copy_in(path, length, &mut text, -ENAMETOOLONG) {
        Ok(path) => path,
        Err(error) => return error,
    };
    match process::resolve(path) {
        Ok(inode) => {
            copy_out(buffer, &ext2::stat_bytes(&inode));
            0
        }
        Err(error) => fs_errno(error),
    }
}

/// `struct stat` of what `fd` refers to, to `buffer`.
fn fstat(fd: u32, buffer: u32) -> i32 {
    let bytes = match process::fd(fd) {
        Some(Open::File { inode, .. }) => match ext2::inode(inode) {
            Ok(inode) => ext2::stat_bytes(&inode),
            Err(error) => return fs_errno(error),
        },
        Some(Open::Keyboard | Open::Screen) => device_stat(),
        None if fd <= 2 => device_stat(), // task 0 in the tests
        None => return -EBADF,
    };
    if !user::check_range(buffer, ext2::STAT_SIZE as u32, true) {
        return -EFAULT;
    }
    copy_out(buffer, &bytes);
    0
}

/// Move `fd`'s offset (`process::seek`); returns the new one. −ESPIPE for fd 0–2.
fn lseek(fd: u32, delta: i32, whence: u32) -> i32 {
    let (inode, offset) = match process::fd(fd) {
        Some(Open::File { inode, offset, .. }) => (inode, offset),
        Some(_) => return -ESPIPE,
        None if fd <= 2 => return -ESPIPE,
        None => return -EBADF,
    };
    let size = match ext2::inode(inode) {
        Ok(inode) => inode.size(),
        Err(error) => return fs_errno(error),
    };
    match process::seek(offset, size, whence, delta) {
        Ok(new) => {
            process::set_offset(fd, new);
            new as i32
        }
        Err(SeekError::Invalid) => -EINVAL,
        Err(SeekError::Overflow) => -EOVERFLOW,
    }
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

    #[test_case]
    fn an_unknown_syscall_is_enosys() {
        assert_eq!(call(99, 0, 0, 0), -ENOSYS);
        assert_eq!(call(5, 0, 0, 0), -ENOSYS, "5 was listdir");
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
        assert_eq!(call(OPEN, 0, 0, 0), -ENOENT, "an empty path");
        assert_eq!(call(OPEN, 0, 0, process::O_WRONLY), -ENOENT, "an empty path, for writing");
        assert_eq!(call(OPEN, 0, 0, 0x4), -EINVAL, "an unknown flag");
        assert_eq!(call(CLOSE, 0, 0, 0), -EBADF);
        assert_eq!(call(EXEC, 0xC010_0000, 5, 0), -EFAULT);
        assert_eq!(call(EXEC, 0, LINE_MAX as u32 + 1, 0), -EINVAL);
        assert_eq!(call(WAIT, 1, 0xC010_0000, 0), -EFAULT);
    }

    /// Task 0 has no user memory for a path and no fd table, so only the checks before the
    /// lookup; the rest through `fstest`, `ls`, `stat` and `sh` (user.rs, test_shell.py).
    #[test_case]
    fn the_step_16_syscalls_check_their_arguments() {
        assert_eq!(call(CHDIR, 0xC010_0000, 1, 0), -EFAULT);
        assert_eq!(call(CHDIR, 0, ext2::PATH_MAX as u32 + 1, 0), -ENAMETOOLONG);
        assert_eq!(call(CHDIR, 0, 0, 0), -ENOENT, "an empty path");
        assert_eq!(call(GETCWD, 0xC010_0000, 255, 0), -EFAULT);
        assert_eq!(call(GETCWD, 0xC010_0000, 0, 0), -ERANGE, "`/` needs 1 byte");
        assert_eq!(call(GETDENTS, 3, 0, 4096, ), -EBADF);
        assert_eq!(call(GETDENTS, 0, 0, 4096), -ENOTDIR, "fd 0 is the keyboard");
        assert_eq!(call(STAT, 0, 0, 0xC010_0000), -EFAULT, "the buffer first");
        assert_eq!(call(FSTAT, 9, 0xC010_0000, 0), -EBADF);
        assert_eq!(call(FSTAT, 1, 0xC010_0000, 0), -EFAULT);
        assert_eq!(call(LSEEK, 0, 0, 0), -ESPIPE);
        assert_eq!(call(LSEEK, 2, 0, 0), -ESPIPE);
        assert_eq!(call(LSEEK, 3, 0, 0), -EBADF);
    }

    /// Only the checks before the lookup; the rest through `wtest` and the programs (user.rs).
    #[test_case]
    fn the_step_17_syscalls_check_their_arguments() {
        for number in [UNLINK, MKDIR, RMDIR] {
            assert_eq!(call(number, 0xC010_0000, 1, 0), -EFAULT);
            assert_eq!(call(number, 0, ext2::PATH_MAX as u32 + 1, 0), -ENAMETOOLONG);
            assert_eq!(call(number, 0, 0, 0), -ENOENT, "an empty path");
        }
        assert_eq!(call(WRITE, 3, 0x0040_0000, 0), -EBADF, "task 0 has no open files");
    }

    #[test_case]
    fn interrupt_mode_checks_its_argument() {
        assert_eq!(call(INTERRUPT_MODE, 2, 0, 0), -EINVAL);
        assert_eq!(call(INTERRUPT_MODE, u32::MAX, 0, 0), -EINVAL);
        assert_eq!(call(INTERRUPT_MODE, 0, 0, 0), 0, "task 0 is not a process: nothing to set");
    }
}
