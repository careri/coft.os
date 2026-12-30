//! Prints one line, then exits with what `write` returned: 18, the bytes printed.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    user::write(user::STDOUT, b"hello from ring 3\n")
}
