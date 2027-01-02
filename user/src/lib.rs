//! The user-program library (steps 12, 13, 16, 17): syscalls and the program entry.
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
// 5 was `listdir`, replaced by `getdents` (step 16).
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

/// `open` flags (Linux's values). Writing gives `-EROFS` until the disk can be written.
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 0x1;
pub const O_RDWR: u32 = 0x2;
pub const O_CREAT: u32 = 0x40;
pub const O_EXCL: u32 = 0x80;
pub const O_TRUNC: u32 = 0x200;
pub const O_APPEND: u32 = 0x400;
pub const O_DIRECTORY: u32 = 0x1_0000;

/// `lseek` whence.
pub const SEEK_SET: u32 = 0;
pub const SEEK_CUR: u32 = 1;
pub const SEEK_END: u32 = 2;

/// `st_mode` type bits.
pub const S_IFMT: u32 = 0xF000;
pub const S_IFREG: u32 = 0x8000;
pub const S_IFDIR: u32 = 0x4000;
pub const S_IFCHR: u32 = 0x2000;
pub const S_IFLNK: u32 = 0xA000;

/// `getdents` record types (`d_type`).
pub const DT_UNKNOWN: u8 = 0;
pub const DT_FIFO: u8 = 1;
pub const DT_CHR: u8 = 2;
pub const DT_DIR: u8 = 4;
pub const DT_BLK: u8 = 6;
pub const DT_REG: u8 = 8;
pub const DT_LNK: u8 = 10;
pub const DT_SOCK: u8 = 12;

/// The fds every program starts with.
pub const STDIN: u32 = 0;
pub const STDOUT: u32 = 1;
pub const STDERR: u32 = 2;

/// The longest path the kernel takes, in bytes.
pub const PATH_MAX: usize = 255;
/// The longest name in a directory, in bytes.
pub const NAME_MAX: usize = 255;
/// The longest `getdents` record: 11 header bytes, the name and its NUL, padded to 4.
pub const DIRENT_MAX: usize = 268;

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

/// Open the file or directory `path` (from the cwd if relative) with `flags` (`O_RDONLY`,
/// `O_DIRECTORY`, …). Returns the fd, or a negative error.
pub fn open(path: &str, flags: u32) -> i32 {
    // SAFETY: `path` is this program's own memory; the kernel only reads it.
    unsafe { syscall(OPEN, path.as_ptr() as u32, path.len() as u32, flags) }
}

/// Close `fd`. Returns 0, or a negative error.
pub fn close(fd: u32) -> i32 {
    // SAFETY: no pointer.
    unsafe { syscall(CLOSE, fd, 0, 0) }
}

/// Make the directory `path` the current one. Returns 0, or a negative error.
pub fn chdir(path: &str) -> i32 {
    // SAFETY: `path` is this program's own memory; the kernel only reads it.
    unsafe { syscall(CHDIR, path.as_ptr() as u32, path.len() as u32, 0) }
}

/// The current directory's path (no NUL) into `buffer`. Returns its length, or a negative error
/// (`-ERANGE`: it does not fit).
pub fn getcwd(buffer: &mut [u8]) -> i32 {
    // SAFETY: `buffer` is this program's own memory; the kernel writes at most its length.
    unsafe { syscall(GETCWD, buffer.as_mut_ptr() as u32, buffer.len() as u32, 0) }
}

/// Records of the directory open as `fd` into `buffer`, from where the last call stopped. Returns
/// the bytes written, 0 at the end, or a negative error (`-EINVAL`: not even one record fits).
/// Read them with [`Dirents`].
pub fn getdents(fd: u32, buffer: &mut [u8]) -> i32 {
    // SAFETY: `buffer` is this program's own memory; the kernel writes at most its length.
    unsafe { syscall(GETDENTS, fd, buffer.as_mut_ptr() as u32, buffer.len() as u32) }
}

/// One record of a [`getdents`] buffer.
pub struct Dirent<'a> {
    pub inode: u32,
    /// The directory offset of the next record (for `lseek`).
    pub next: u32,
    /// `DT_REG`, `DT_DIR`, …
    pub kind: u8,
    pub name: &'a [u8],
}

impl Dirent<'_> {
    /// `.` or `..`.
    pub fn is_dot(&self) -> bool {
        self.name == b"." || self.name == b".."
    }
}

/// The records in the first bytes of a [`getdents`] buffer.
pub struct Dirents<'a> {
    bytes: &'a [u8],
}

impl<'a> Dirents<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Dirents { bytes }
    }
}

impl<'a> Iterator for Dirents<'a> {
    type Item = Dirent<'a>;

    fn next(&mut self) -> Option<Dirent<'a>> {
        if self.bytes.len() < 12 {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes([self.bytes[at], self.bytes[at + 1], self.bytes[at + 2], self.bytes[at + 3]]);
        let length = u16::from_le_bytes([self.bytes[8], self.bytes[9]]) as usize;
        if length < 12 || length > self.bytes.len() {
            return None;
        }
        let name = &self.bytes[11..length];
        let name = &name[..name.iter().position(|&byte| byte == 0).unwrap_or(name.len())];
        let dirent = Dirent { inode: word(0), next: word(4), kind: self.bytes[10], name };
        self.bytes = &self.bytes[length..];
        Some(dirent)
    }
}

/// A file's `struct stat` (the kernel's layout: eleven 32-bit values).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Stat {
    pub ino: u32,
    /// Type bits (`S_IFMT`) and permissions.
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    /// Space taken, in 512-byte units.
    pub blocks: u32,
    pub blksize: u32,
    pub atime: u32,
    pub mtime: u32,
    pub ctime: u32,
}

/// The `Stat` of `path` (from the cwd if relative). `Err` holds the negative error.
pub fn stat(path: &str) -> Result<Stat, i32> {
    let mut stat = Stat::default();
    // SAFETY: `path` and `stat` are this program's own memory; the kernel writes 44 bytes to `stat`.
    match unsafe { syscall(STAT, path.as_ptr() as u32, path.len() as u32, &raw mut stat as u32) } {
        0 => Ok(stat),
        error => Err(error),
    }
}

/// The `Stat` of what `fd` refers to (fd 0–2: a character device). `Err` holds the negative error.
pub fn fstat(fd: u32) -> Result<Stat, i32> {
    let mut stat = Stat::default();
    // SAFETY: `stat` is this program's own memory; the kernel writes 44 bytes there.
    match unsafe { syscall(FSTAT, fd, &raw mut stat as u32, 0) } {
        0 => Ok(stat),
        error => Err(error),
    }
}

/// Move `fd`'s offset: to `offset` from the start (`SEEK_SET`), the current offset (`SEEK_CUR`) or
/// the end (`SEEK_END`). Returns the new offset, or a negative error.
pub fn lseek(fd: u32, offset: i32, whence: u32) -> i32 {
    // SAFETY: no pointer.
    unsafe { syscall(LSEEK, fd, offset as u32, whence) }
}

/// Remove the file `path` (not a directory: `-EISDIR`). An open file stays readable until its last
/// `close`. Returns 0, or a negative error.
pub fn unlink(path: &str) -> i32 {
    // SAFETY: `path` is this program's own memory; the kernel only reads it.
    unsafe { syscall(UNLINK, path.as_ptr() as u32, path.len() as u32, 0) }
}

/// Make the directory `path` (mode 0755). Returns 0, or a negative error (`-EEXIST`).
pub fn mkdir(path: &str) -> i32 {
    // SAFETY: `path` is this program's own memory; the kernel only reads it.
    unsafe { syscall(MKDIR, path.as_ptr() as u32, path.len() as u32, 0) }
}

/// Remove the empty directory `path`. Returns 0, or a negative error (`-ENOTEMPTY`, `-EBUSY`: a
/// process's cwd).
pub fn rmdir(path: &str) -> i32 {
    // SAFETY: `path` is this program's own memory; the kernel only reads it.
    unsafe { syscall(RMDIR, path.as_ptr() as u32, path.len() as u32, 0) }
}

/// Print `PROGRAM: PATH: error N` and a newline.
pub fn print_error(program: &str, path: &str, error: i32) {
    print(program);
    print(": ");
    print(path);
    print(": error ");
    print_number(error);
    print("\n");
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
