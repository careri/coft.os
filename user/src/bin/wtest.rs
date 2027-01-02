//! `wtest`: the step 17 writing syscalls, checked from ring 3, in a folder `/wt` it makes and
//! removes. Each check that fails prints `wtest: check N failed` and sets bit N of the exit code;
//! 0 means all passed. The kernel tests run it (`user.rs`), and so does `tools/test_user.py`.

#![no_std]
#![no_main]

use user::*;

user::entry!(main);

/// A piece of the big file and read-back space: in `.bss`, not on the one-page user stack.
static mut BUFFER: [u8; 1024] = [0; 1024];

const FOLDER: &str = "/wt";
const FILE: &str = "/wt/a";
/// 280 KiB: past the 12 direct and 256 single-indirect blocks (268 KiB), so double-indirect.
const BIG_KIB: usize = 280;

fn main(_args: &str) -> i32 {
    // SAFETY: the only reference to BUFFER; a program has one thread.
    let buffer = unsafe { &mut *(&raw mut BUFFER) };
    if mkdir(FOLDER) != 0 {
        print("wtest: cannot make /wt\n");
        return -1;
    }
    let checks: [fn(&mut [u8; 1024]) -> bool; 13] =
        [create_write_read, write_in_the_middle, a_hole_reads_as_zeros, append, truncate, exclusive,
         wrong_direction, write_to_a_directory, mkdir_rmdir, remove_errors, unlink_an_open_file, a_big_file,
         clean_up];
    let mut failed = 0;
    for (index, check) in checks.iter().enumerate() {
        if !check(buffer) {
            print("wtest: check ");
            print_number(index as i32);
            print(" failed\n");
            failed |= 1 << index;
        }
    }
    failed
}

fn size(path: &str) -> i32 {
    stat(path).map_or(-1, |stat| stat.size as i32)
}

/// Read `expected.len()` bytes at `offset` and compare.
fn bytes_at(fd: u32, offset: i32, expected: &[u8], buffer: &mut [u8; 1024]) -> bool {
    let bytes = &mut buffer[..expected.len()];
    lseek(fd, offset, SEEK_SET) == offset && read(fd, bytes) == expected.len() as i32 && bytes == expected
}

/// 0: create a new file, write, read back from the start.
fn create_write_read(buffer: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_RDWR | O_CREAT | O_EXCL);
    if fd < 0 {
        return false;
    }
    let fd = fd as u32;
    let ok = write(fd, b"hello world") == 11 && bytes_at(fd, 0, b"hello world", buffer)
        && stat(FILE).is_ok_and(|stat| stat.mode & S_IFMT == S_IFREG && stat.mode & 0o777 == 0o644 && stat.nlink == 1);
    close(fd);
    ok && size(FILE) == 11
}

/// 1: `lseek` into the file and write over its middle; the size stays.
fn write_in_the_middle(buffer: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_RDWR) as u32;
    let ok = lseek(fd, 6, SEEK_SET) == 6 && write(fd, b"WORLD") == 5 && bytes_at(fd, 0, b"hello WORLD", buffer);
    close(fd);
    ok && size(FILE) == 11
}

/// 2: write past the end: the gap reads as zeros.
fn a_hole_reads_as_zeros(buffer: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_RDWR) as u32;
    let ok = lseek(fd, 3000, SEEK_SET) == 3000 && write(fd, b"x") == 1
        && bytes_at(fd, 11, &[0; 100], buffer) && bytes_at(fd, 2990, &[0; 10], buffer)
        && bytes_at(fd, 3000, b"x", buffer);
    close(fd);
    ok && size(FILE) == 3001
}

/// 3: `O_APPEND` writes at the end, wherever the offset is.
fn append(buffer: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_RDWR | O_APPEND) as u32;
    let ok = lseek(fd, 0, SEEK_SET) == 0 && write(fd, b"!") == 1 && lseek(fd, 0, SEEK_CUR) == 3002
        && bytes_at(fd, 3000, b"x!", buffer);
    close(fd);
    ok && size(FILE) == 3002
}

/// 4: `O_TRUNC` empties the file.
fn truncate(_: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_WRONLY | O_TRUNC);
    close(fd as u32);
    fd >= 0 && stat(FILE).is_ok_and(|stat| stat.size == 0 && stat.blocks == 0)
}

/// 5: `O_CREAT | O_EXCL` on a file that exists: −EEXIST; `O_CREAT` alone opens it.
fn exclusive(_: &mut [u8; 1024]) -> bool {
    let fd = open(FILE, O_WRONLY | O_CREAT);
    close(fd as u32);
    open(FILE, O_WRONLY | O_CREAT | O_EXCL) == -EEXIST && fd >= 0
}

/// 6: `read` on an `O_WRONLY` fd and `write` on an `O_RDONLY` fd: −EBADF.
fn wrong_direction(_: &mut [u8; 1024]) -> bool {
    let writer = open(FILE, O_WRONLY) as u32;
    let reader = open(FILE, O_RDONLY) as u32;
    let ok = read(writer, &mut [0u8; 4]) == -EBADF && write(reader, b"no") == -EBADF;
    close(writer);
    close(reader);
    ok
}

/// 7: a directory cannot be opened for writing (−EISDIR), also with `O_CREAT`.
fn write_to_a_directory(_: &mut [u8; 1024]) -> bool {
    open(FOLDER, O_WRONLY) == -EISDIR && open(FOLDER, O_RDWR | O_CREAT) == -EISDIR
}

/// 8: `mkdir` makes a directory with two links and adds one to its parent; `rmdir` undoes it.
fn mkdir_rmdir(_: &mut [u8; 1024]) -> bool {
    let links = |path| stat(path).map_or(0, |stat| stat.nlink);
    let before = links(FOLDER);
    let made = mkdir("/wt/d") == 0 && mkdir("/wt/d") == -EEXIST
        && stat("/wt/d").is_ok_and(|stat| stat.mode & S_IFMT == S_IFDIR && stat.nlink == 2)
        && links(FOLDER) == before + 1
        && stat("/wt/d/..").is_ok_and(|parent| stat(FOLDER).is_ok_and(|folder| parent.ino == folder.ino));
    made && rmdir("/wt/d") == 0 && stat("/wt/d").err() == Some(-ENOENT) && links(FOLDER) == before
}

/// 9: `rmdir` of a non-empty directory or a file, `unlink` of a directory, names in a missing folder.
fn remove_errors(_: &mut [u8; 1024]) -> bool {
    rmdir(FOLDER) == -ENOTEMPTY && rmdir(FILE) == -ENOTDIR && unlink(FOLDER) == -EISDIR
        && unlink("/wt/nosuch") == -ENOENT && mkdir("/nosuch/d") == -ENOENT
}

/// 10: an unlinked file stays readable through an open fd; its name is gone at once.
fn unlink_an_open_file(buffer: &mut [u8; 1024]) -> bool {
    let fd = open("/wt/gone", O_RDWR | O_CREAT);
    if fd < 0 {
        return false;
    }
    let fd = fd as u32;
    let ok = write(fd, b"still here") == 10 && unlink("/wt/gone") == 0
        && stat("/wt/gone").err() == Some(-ENOENT) && bytes_at(fd, 0, b"still here", buffer)
        && write(fd, b"!") == 1;
    close(fd) == 0 && ok && open("/wt/gone", O_RDONLY) == -ENOENT
}

/// 11: a file of 280 KiB (double-indirect blocks), each KiB filled with its number; read back
/// some KiB, then removed.
fn a_big_file(buffer: &mut [u8; 1024]) -> bool {
    let fd = open("/wt/big", O_WRONLY | O_CREAT | O_EXCL);
    if fd < 0 {
        return false;
    }
    let mut ok = true;
    for kib in 0..BIG_KIB {
        buffer.fill(kib as u8);
        ok &= write(fd as u32, buffer) == 1024;
    }
    close(fd as u32);
    let fd = open("/wt/big", O_RDONLY) as u32;
    for kib in [0, 11, 12, 267, 268, BIG_KIB - 1] {
        let expected = [kib as u8; 16];
        ok &= bytes_at(fd, (kib * 1024 + 1000) as i32, &expected, buffer);
    }
    ok &= read(fd, &mut buffer[..]) == 8 && buffer[..8] == [(BIG_KIB - 1) as u8; 8];
    close(fd);
    ok && size("/wt/big") == (BIG_KIB * 1024) as i32 && unlink("/wt/big") == 0
}

/// 12: remove the file and the folder.
fn clean_up(_: &mut [u8; 1024]) -> bool {
    unlink(FILE) == 0 && rmdir(FOLDER) == 0 && stat(FOLDER).err() == Some(-ENOENT)
}
