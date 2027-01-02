//! `put PATH TEXT…`: write the text after the path, and a newline, to the file, made if missing
//! and emptied if it exists. Exits 0, or a negative error with a line `put: PATH: error N`
//! (`-ENOSPC`: the disk is full).

#![no_std]
#![no_main]

use user::{O_CREAT, O_TRUNC, O_WRONLY};

user::entry!(main);

fn main(args: &str) -> i32 {
    let (path, text) = match args.find(' ') {
        Some(space) => (&args[..space], args[space..].trim_start_matches(' ')),
        None => (args, ""),
    };
    if path.is_empty() {
        user::print("usage: put PATH TEXT...\n");
        return 1;
    }
    let fd = user::open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if fd < 0 {
        user::print_error("put", path, fd);
        return fd;
    }
    let mut code = write_all(fd as u32, text.as_bytes());
    if code == 0 {
        code = write_all(fd as u32, b"\n");
    }
    if code < 0 {
        user::print_error("put", path, code);
    }
    user::close(fd as u32);
    code
}

/// Write every byte (a short write goes on from where it stopped). 0, or a negative error.
fn write_all(fd: u32, mut bytes: &[u8]) -> i32 {
    while !bytes.is_empty() {
        let written = user::write(fd, bytes);
        if written <= 0 {
            return if written == 0 { -user::ENOSPC } else { written };
        }
        bytes = &bytes[written as usize..];
    }
    0
}
