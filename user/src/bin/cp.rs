//! `cp SOURCE DEST`: copy the file SOURCE to DEST, which is made if missing and emptied if it
//! exists (not a directory: give DEST's full path). Reads and writes 512 bytes at a time. Exits 0,
//! or a negative error with a line `cp: PATH: error N` (`-ENOSPC`: the disk is full).

#![no_std]
#![no_main]

use user::{O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};

user::entry!(main);

/// In `.bss`, not on the one-page user stack.
static mut BUFFER: [u8; 512] = [0; 512];

fn main(args: &str) -> i32 {
    let mut words = args.split(' ').filter(|word| !word.is_empty());
    let (Some(source), Some(dest), None) = (words.next(), words.next(), words.next()) else {
        user::print("usage: cp SOURCE DEST\n");
        return 1;
    };
    let from = user::open(source, O_RDONLY);
    if from < 0 {
        user::print_error("cp", source, from);
        return from;
    }
    let to = user::open(dest, O_WRONLY | O_CREAT | O_TRUNC);
    if to < 0 {
        user::print_error("cp", dest, to);
        user::close(from as u32);
        return to;
    }
    let code = copy(from as u32, to as u32, source, dest);
    user::close(from as u32);
    user::close(to as u32);
    code
}

fn copy(from: u32, to: u32, source: &str, dest: &str) -> i32 {
    // SAFETY: the only reference to BUFFER; a program has one thread.
    let buffer = unsafe { &mut *(&raw mut BUFFER) };
    loop {
        let count = user::read(from, buffer);
        if count == 0 {
            return 0;
        }
        if count < 0 {
            user::print_error("cp", source, count);
            return count;
        }
        let mut rest = &buffer[..count as usize];
        while !rest.is_empty() {
            let written = user::write(to, rest);
            if written <= 0 {
                let error = if written == 0 { -user::ENOSPC } else { written };
                user::print_error("cp", dest, error);
                return error;
            }
            rest = &rest[written as usize..];
        }
    }
}
