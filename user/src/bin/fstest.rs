//! `fstest`: the step 16 syscalls that no other program makes (the writing ones: `wtest`), checked from ring 3. Each check that
//! fails prints `fstest: check N failed` and sets bit N of the exit code; 0 means all passed. The
//! kernel tests run it (`user.rs`), and so does `tools/test_user.py`.

#![no_std]
#![no_main]

use user::*;

user::entry!(main);

/// `getdents` records and `getcwd` text: in `.bss`, not on the one-page user stack.
static mut BUFFER: [u8; 1024] = [0; 1024];

fn main(_args: &str) -> i32 {
    // SAFETY: the only reference to BUFFER; a program has one thread.
    let buffer = unsafe { &mut *(&raw mut BUFFER) };
    let checks: [fn(&mut [u8; 1024]) -> bool; 10] =
        [seek_set, seek_end, seek_errors, seek_a_device, write_flags, directories, fstat_works, getdents_works,
         getcwd_works, chdir_works];
    let mut failed = 0;
    for (index, check) in checks.iter().enumerate() {
        if !check(buffer) {
            print("fstest: check ");
            print_number(index as i32);
            print(" failed\n");
            failed |= 1 << index;
        }
    }
    failed
}

/// `/hello.txt` starts "Hello from the disk.".
fn open_text() -> u32 {
    open("/hello.txt", O_RDONLY) as u32
}

fn read_is(fd: u32, expected: &[u8]) -> bool {
    let mut bytes = [0u8; 8];
    let bytes = &mut bytes[..expected.len()];
    read(fd, bytes) == expected.len() as i32 && bytes == expected
}

/// 0: `SEEK_SET`, then read from there.
fn seek_set(_: &mut [u8; 1024]) -> bool {
    let fd = open_text();
    let ok = lseek(fd, 6, SEEK_SET) == 6 && read_is(fd, b"from") && lseek(fd, 0, SEEK_CUR) == 10;
    close(fd);
    ok
}

/// 1: `SEEK_END`: the last byte is the newline; at the end a read gives 0.
fn seek_end(_: &mut [u8; 1024]) -> bool {
    let fd = open_text();
    let Ok(stat) = fstat(fd) else { return false };
    let size = stat.size as i32;
    let ok = lseek(fd, -1, SEEK_END) == size - 1 && read_is(fd, b"\n") && read(fd, &mut [0u8; 4]) == 0
        && lseek(fd, 10, SEEK_END) == size + 10 && read(fd, &mut [0u8; 4]) == 0;
    close(fd);
    ok
}

/// 2: a negative result and a bad whence are `-EINVAL`, a bad fd `-EBADF`.
fn seek_errors(_: &mut [u8; 1024]) -> bool {
    let fd = open_text();
    let ok = lseek(fd, -1, SEEK_SET) == -EINVAL && lseek(fd, 0, 3) == -EINVAL && lseek(7, 0, SEEK_SET) == -EBADF
        && lseek(fd, 0, SEEK_CUR) == 0;
    close(fd);
    ok
}

/// 3: the keyboard and the screen cannot seek.
fn seek_a_device(_: &mut [u8; 1024]) -> bool {
    lseek(STDIN, 0, SEEK_SET) == -ESPIPE && lseek(STDOUT, 0, SEEK_CUR) == -ESPIPE
}

/// 4: bad flags are refused; a directory does not open for writing (step 17: files do, `wtest`).
fn write_flags(_: &mut [u8; 1024]) -> bool {
    open("/hello.txt", 0x4) == -EINVAL && open("/hello.txt", 3) == -EINVAL && open("/bin", O_WRONLY) == -EISDIR
        && open("/nosuch", O_WRONLY) == -ENOENT
}

/// 5: a directory opens, but does not `read`; the path errors.
fn directories(_: &mut [u8; 1024]) -> bool {
    let fd = open("/bin", O_DIRECTORY);
    let ok = fd >= 0 && read(fd as u32, &mut [0u8; 4]) == -EISDIR && open("/hello.txt", O_DIRECTORY) == -ENOTDIR
        && open("/hello.txt/x", O_RDONLY) == -ENOTDIR && open("/nosuch", O_RDONLY) == -ENOENT;
    close(fd as u32);
    ok
}

/// 6: `fstat` agrees with `stat`; fd 1 is a character device.
fn fstat_works(_: &mut [u8; 1024]) -> bool {
    let fd = open_text();
    let ok = match (fstat(fd), stat("/hello.txt"), fstat(STDOUT)) {
        (Ok(by_fd), Ok(by_path), Ok(screen)) => by_fd.ino == by_path.ino && by_fd.size == by_path.size
            && by_fd.mode & S_IFMT == S_IFREG && screen.mode & S_IFMT == S_IFCHR,
        _ => false,
    };
    close(fd);
    ok && fstat(7).err() == Some(-EBADF) && stat("/bin").is_ok_and(|bin| bin.mode & S_IFMT == S_IFDIR)
}

/// 7: too small a buffer; `.` first; `lseek` to a `d_off`; into the middle of a record, `getdents`
/// goes on from the next one (step 17).
fn getdents_works(buffer: &mut [u8; 1024]) -> bool {
    let fd = open("/", O_DIRECTORY);
    if fd < 0 {
        return false;
    }
    let fd = fd as u32;
    let mut ok = getdents(fd, &mut buffer[..12]) == -EINVAL;
    let length = getdents(fd, buffer);
    let next = Dirents::new(&buffer[..length.max(0) as usize]).next().map(|first| (first.name == b".", first.next));
    ok &= matches!(next, Some((true, _)));
    if let Some((_, off)) = next {
        ok &= lseek(fd, off as i32, SEEK_SET) == off as i32;
        let length = getdents(fd, buffer);
        ok &= Dirents::new(&buffer[..length.max(0) as usize]).next().is_some_and(|second| second.name == b"..");
    }
    ok &= lseek(fd, 1, SEEK_SET) == 1;
    let length = getdents(fd, buffer);
    ok &= Dirents::new(&buffer[..length.max(0) as usize]).next().is_some_and(|second| second.name == b"..");
    ok &= getdents(STDIN, buffer) == -ENOTDIR && getdents(7, buffer) == -EBADF;
    close(fd);
    ok
}

/// 8: `getcwd` gives `/` and refuses a buffer too small.
fn getcwd_works(buffer: &mut [u8; 1024]) -> bool {
    getcwd(&mut buffer[..0]) == -ERANGE && getcwd(buffer) == 1 && buffer[0] == b'/'
}

/// 9: `chdir`, then relative paths from there; back with `..`.
fn chdir_works(buffer: &mut [u8; 1024]) -> bool {
    let mut ok = chdir("/bin") == 0 && getcwd(buffer) == 4 && &buffer[..4] == b"/bin";
    let fd = open("hello", O_RDONLY);
    ok &= fd >= 0 && read_is(fd as u32, b"\x7fELF");
    close(fd as u32);
    ok &= chdir("hello") == -ENOTDIR && chdir("nosuch") == -ENOENT && chdir("") == -ENOENT;
    ok &= getcwd(buffer) == 4;
    ok &= chdir("../bin/./..") == 0 && getcwd(buffer) == 1 && buffer[0] == b'/';
    ok && stat("hello.txt").is_ok()
}
