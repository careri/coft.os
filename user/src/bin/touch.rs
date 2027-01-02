//! `touch PATH…`: make each file that does not exist, empty (mode 0644); one that exists is left
//! as it is (its times do not change). Exits 0, or the last negative error (a line
//! `touch: PATH: error N` for each path that fails).

#![no_std]
#![no_main]

use user::{O_CREAT, O_WRONLY};

user::entry!(main);

fn main(args: &str) -> i32 {
    if args.is_empty() {
        user::print("usage: touch PATH...\n");
        return 1;
    }
    let mut code = 0;
    for path in args.split(' ').filter(|word| !word.is_empty()) {
        let fd = user::open(path, O_WRONLY | O_CREAT);
        if fd < 0 {
            user::print_error("touch", path, fd);
            code = fd;
        } else {
            user::close(fd as u32);
        }
    }
    code
}
