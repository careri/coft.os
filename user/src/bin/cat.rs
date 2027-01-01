//! `cat PATH`: prints a file on the disk, the path taken from the cwd if relative (open, read in 64-byte pieces, write to fd 1). Exits 0, or 1
//! with a message if the file cannot be opened.

#![no_std]
#![no_main]

user::entry!(main);

fn main(args: &str) -> i32 {
    let name = args.trim();
    let fd = user::open(name, user::O_RDONLY);
    if fd < 0 {
        user::print("cat: ");
        user::print(name);
        user::print(": error ");
        user::print_number(fd);
        user::print("\n");
        return 1;
    }
    let mut piece = [0u8; 64];
    loop {
        match user::read(fd as u32, &mut piece) {
            0 => break,
            count if count > 0 => {
                user::write(user::STDOUT, &piece[..count as usize]);
            }
            error => return error,
        }
    }
    user::close(fd as u32)
}
