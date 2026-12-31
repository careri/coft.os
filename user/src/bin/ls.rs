//! `ls [DIR]`: one line per entry of DIR (default `/`), without `.` and `..` (`listdir` until it
//! gives 0). Exits with the entry count, or the negative error (`-ENOTDIR`, `-ENOENT`, …).

#![no_std]
#![no_main]

user::entry!(main);

/// A name of up to 255 bytes: in `.bss`, not on the one-page user stack.
static mut NAME: [u8; user::NAME_MAX] = [0; user::NAME_MAX];

fn main(args: &str) -> i32 {
    let dir = if args.is_empty() { "/" } else { args };
    // SAFETY: the only reference to NAME; a program has one thread.
    let name = unsafe { &mut *(&raw mut NAME) };
    let mut index = 0;
    loop {
        match user::listdir(dir, index, name) {
            0 => return index as i32,
            length if length > 0 => {
                user::write(user::STDOUT, &name[..length as usize]);
                user::print("\n");
                index += 1;
            }
            error => return error,
        }
    }
}
