//! A lock-free queue for one interrupt handler and the idle loop (step 7; the serial port uses it
//! too from step 7b).

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// A queue for one writer (the interrupt handler) and one reader (the idle loop), with no lock:
/// the writer only moves `head`, the reader only moves `tail`.
pub struct RingBuffer<const N: usize> {
    bytes: [AtomicU8; N],
    head: AtomicU32, // next slot to write; counts up forever (wraps at 2^32, N divides it)
    tail: AtomicU32, // next slot to read
    dropped: AtomicU32,
}

impl<const N: usize> RingBuffer<N> {
    const ASSERT_POWER_OF_TWO: () = assert!(N.is_power_of_two());

    pub const fn new() -> Self {
        let () = Self::ASSERT_POWER_OF_TWO;
        Self { bytes: [const { AtomicU8::new(0) }; N], head: AtomicU32::new(0),
               tail: AtomicU32::new(0), dropped: AtomicU32::new(0) }
    }

    /// Writer side. A full buffer drops the new byte and counts it.
    pub fn push(&self, byte: u8) {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) as usize == N {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.bytes[head as usize % N].store(byte, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release); // the byte is visible first
    }

    /// Reader side.
    pub fn pop(&self) -> Option<u8> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let byte = self.bytes[tail as usize % N].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(byte)
    }

    #[cfg(test)]
    pub fn dropped(&self) -> u32 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn ring_buffer_order_wrap_and_full() {
        let buffer = RingBuffer::<4>::new();
        for round in 0..3u8 {
            // Fill it, one more is dropped, then empty it: the slots wrap around each round.
            for i in 0..5 {
                buffer.push(round * 10 + i);
            }
            for i in 0..4 {
                assert_eq!(buffer.pop(), Some(round * 10 + i));
            }
            assert_eq!(buffer.pop(), None);
        }
        assert_eq!(buffer.dropped(), 3);
    }
}
