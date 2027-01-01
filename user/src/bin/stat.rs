//! `stat PATH…`: for each path (from the cwd if relative) one line from the `stat` syscall:
//! `PATH: inode N, TYPE, SIZE bytes, links N, mode 0755, uid 0, gid 0`. Exits 0, or the last
//! negative error (a line `stat: PATH: error N` for each path that fails).

#![no_std]
#![no_main]

use user::{print, print_number};

user::entry!(main);

fn main(args: &str) -> i32 {
    if args.is_empty() {
        print("usage: stat PATH...\n");
        return 1;
    }
    let mut code = 0;
    for path in args.split(' ').filter(|word| !word.is_empty()) {
        match user::stat(path) {
            Ok(stat) => show(path, &stat),
            Err(error) => {
                print("stat: ");
                print(path);
                print(": error ");
                print_number(error);
                print("\n");
                code = error;
            }
        }
    }
    code
}

fn show(path: &str, stat: &user::Stat) {
    print(path);
    print(": inode ");
    print_number(stat.ino as i32);
    print(match stat.mode & user::S_IFMT {
        user::S_IFREG => ", file, ",
        user::S_IFDIR => ", directory, ",
        user::S_IFLNK => ", symlink, ",
        user::S_IFCHR => ", character device, ",
        _ => ", other, ",
    });
    print_number(stat.size as i32);
    print(" bytes, links ");
    print_number(stat.nlink as i32);
    print(", mode ");
    print_octal(stat.mode & 0o7777);
    print(", uid ");
    print_number(stat.uid as i32);
    print(", gid ");
    print_number(stat.gid as i32);
    print("\n");
}

/// Four octal digits: `0755`.
fn print_octal(value: u32) {
    let digits = [3, 2, 1, 0].map(|shift| b'0' + ((value >> (3 * shift)) & 7) as u8);
    user::write(user::STDOUT, &digits);
}
