//! Waits for one key (`read` from fd 0 blocks until there is one), then exits with its byte:
//! `x` gives 120.

#![no_std]
#![no_main]

user::entry!(main);

fn main(_args: &str) -> i32 {
    let mut key = [0u8; 1];
    match user::read(0, &mut key) {
        1 => key[0] as i32,
        error => error,
    }
}
