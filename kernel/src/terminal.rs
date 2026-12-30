//! The terminal (step 13): keys for user programs, as fd 0.
//!
//! kmain's idle loop decodes every key (PS/2 keyboard and COM1, `input.rs`). While a program
//! started by the `run` command is in the foreground, the keys go to [`push`] instead of the
//! command line: as bytes into a 64-byte ring, and every task blocked in [`read`] is woken. A
//! reader that finds the ring empty blocks in [`tasks::wait_until`] and uses no CPU until then.
//! When the foreground program ends the ring is emptied and the command line gets the keys back.
//! See `docs/kernel/terminal.md`.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::input::Key;
use crate::sync::{without_interrupts, SpinLock};
use crate::tasks::{self, WaitQueue};

const SIZE: usize = 64;

struct Ring {
    bytes: [u8; SIZE],
    start: usize,
    length: usize,
}

impl Ring {
    const fn new() -> Self {
        Self { bytes: [0; SIZE], start: 0, length: 0 }
    }

    /// Add a byte; `false` if full (the byte is dropped).
    fn push(&mut self, byte: u8) -> bool {
        if self.length == SIZE {
            return false;
        }
        self.bytes[(self.start + self.length) % SIZE] = byte;
        self.length += 1;
        true
    }

    /// Move up to `buffer.len()` bytes out; returns how many.
    fn take(&mut self, buffer: &mut [u8]) -> usize {
        let count = self.length.min(buffer.len());
        for slot in &mut buffer[..count] {
            *slot = self.bytes[self.start];
            self.start = (self.start + 1) % SIZE;
        }
        self.length -= count;
        count
    }
}

static INPUT: SpinLock<Ring> = SpinLock::new(Ring::new());
static READERS: WaitQueue = WaitQueue::new();
/// Task id of the foreground program; 0 = none (task 0 is kmain, never a program).
static FOREGROUND: AtomicU32 = AtomicU32::new(0);

/// The byte a key gives a program: printable characters as themselves, Enter `\n`, Backspace
/// 0x08, Tab `\t`, Escape 0x1B, Ctrl+letter 1-26. Arrows give nothing.
pub fn byte_of(key: Key) -> Option<u8> {
    match key {
        Key::Char(byte) => Some(byte),
        Key::Enter => Some(b'\n'),
        Key::Backspace => Some(0x08),
        Key::Tab => Some(b'\t'),
        Key::Escape => Some(0x1B),
        Key::Control(letter) if letter.is_ascii_lowercase() => Some(letter - b'a' + 1),
        _ => None,
    }
}

/// A key for the programs: its byte into the ring ([`push_byte`]).
pub fn push(key: Key) {
    if let Some(byte) = byte_of(key) {
        push_byte(byte);
    }
}

/// A byte for the programs: into the ring (dropped when full), then wake the readers. Also used by
/// Ctrl+C for a process in `Mode::Byte` (0x03, `process::interrupt`).
pub fn push_byte(byte: u8) {
    without_interrupts(|| INPUT.lock().push(byte));
    tasks::wake_all(&READERS);
}

/// Block until at least one byte is there, then take up to `buffer.len()`. Returns the count
/// (0 for an empty buffer), or `None` if the task's end was requested meanwhile (Ctrl+C).
pub fn read(buffer: &mut [u8]) -> Option<usize> {
    if buffer.is_empty() {
        return Some(0);
    }
    let mut count = 0;
    // Taken inside the check: two readers never both see one byte.
    tasks::wait_until(&READERS, || {
        count = INPUT.lock().take(buffer);
        count > 0
    }).then_some(count)
}

/// The program that gets the keys: task `id`.
pub fn set_foreground(id: u32) {
    FOREGROUND.store(id, Ordering::Release);
}

/// The foreground program's task id, if there is one.
pub fn foreground() -> Option<u32> {
    match FOREGROUND.load(Ordering::Acquire) {
        0 => None,
        id => Some(id),
    }
}

/// Task `id` ends: if it is the foreground program, there is none any more and the keys it did not
/// read are dropped.
pub fn ended(id: u32) {
    if FOREGROUND.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        clear();
    }
}

/// How many bytes wait in the ring, for the tests.
#[cfg(test)]
pub fn pending() -> usize {
    without_interrupts(|| INPUT.lock().length)
}

/// Drop every byte in the ring.
pub fn clear() {
    without_interrupts(|| *INPUT.lock() = Ring::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn keys_become_bytes() {
        assert_eq!(byte_of(Key::Char(b'x')), Some(b'x'));
        assert_eq!(byte_of(Key::Enter), Some(b'\n'));
        assert_eq!(byte_of(Key::Backspace), Some(0x08));
        assert_eq!(byte_of(Key::Control(b'c')), Some(3));
        assert_eq!(byte_of(Key::Up), None);
    }

    #[test_case]
    fn the_ring_keeps_order_and_drops_when_full() {
        let mut ring = Ring::new();
        for byte in 0..SIZE as u8 + 3 {
            ring.push(byte);
        }
        let mut buffer = [0u8; SIZE + 3];
        assert_eq!(ring.take(&mut buffer), SIZE, "the 3 extra were dropped");
        assert!(buffer[..SIZE].iter().enumerate().all(|(i, &b)| b == i as u8));
        ring.push(7);
        assert_eq!(ring.take(&mut buffer[..0]), 0);
        assert_eq!(ring.take(&mut buffer), 1, "wraps around");
        assert_eq!(buffer[0], 7);
    }

    #[test_case]
    fn ending_the_foreground_program_drops_its_keys() {
        clear();
        set_foreground(77);
        push(Key::Char(b'a'));
        ended(5);
        assert_eq!(foreground(), Some(77), "another task's end changes nothing");
        ended(77);
        assert_eq!(foreground(), None);
        assert_eq!(INPUT.lock().length, 0);
    }
}
