//! Counts its starts in a static, spins past several time slices, then exits with the count.
//! Each program has its own address space (step 13), so two run at once and both exit with 1;
//! with shared memory the second would see 2.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};

user::entry!(main);

static STARTS: AtomicU32 = AtomicU32::new(0);
/// Loop rounds: a few hundred ms in QEMU, many 10 ms time slices.
const SPIN: u32 = 2_000_000;

fn main(_args: &str) -> i32 {
    STARTS.fetch_add(1, Ordering::Relaxed);
    for round in 0..SPIN {
        core::hint::black_box(round);
    }
    STARTS.load(Ordering::Relaxed) as i32
}
