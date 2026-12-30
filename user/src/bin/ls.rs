//! `ls`: one line per file on the disk (`listdir` until it gives 0). Exits with the file count.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    let mut name = [0u8; 32];
    let mut index = 0;
    loop {
        match user::listdir(index, &mut name) {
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
