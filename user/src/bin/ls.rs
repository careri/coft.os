//! `ls [DIR]`: one line per entry of DIR (default `.`, the current directory), without `.` and `..`:
//! `open(DIR, O_DIRECTORY)`, then `getdents` until it gives 0. Exits with the entry count, or the
//! negative error (`-ENOTDIR`, `-ENOENT`, …).

#![no_std]
#![no_main]

user::entry!(main);

/// `getdents` records: in `.bss`, not on the one-page user stack. Holds at least three of the
/// longest records.
static mut BUFFER: [u8; 1024] = [0; 1024];

fn main(args: &str) -> i32 {
    let dir = if args.is_empty() { "." } else { args };
    let fd = user::open(dir, user::O_DIRECTORY);
    if fd < 0 {
        return fd;
    }
    // SAFETY: the only reference to BUFFER; a program has one thread.
    let buffer = unsafe { &mut *(&raw mut BUFFER) };
    let mut count = 0;
    loop {
        match user::getdents(fd as u32, buffer) {
            0 => break,
            length if length > 0 => {
                for entry in user::Dirents::new(&buffer[..length as usize]).filter(|entry| !entry.is_dot()) {
                    user::write(user::STDOUT, entry.name);
                    user::print("\n");
                    count += 1;
                }
            }
            error => {
                user::close(fd as u32);
                return error;
            }
        }
    }
    user::close(fd as u32);
    count
}
