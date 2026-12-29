//! Prints one line, then exits with what `write` returned: 18, the bytes printed.

#![no_std]
#![no_main]

user::entry!(main);

fn main() -> i32 {
    user::write(b"hello from ring 3\n")
}
