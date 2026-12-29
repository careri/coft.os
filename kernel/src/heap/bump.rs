//! A bump allocator (step 10): the simplest heap there is, kept for its unit tests and as the
//! first picture in `docs/kernel/heap.md`. The kernel's global allocator is the free list.
//!
//! One pointer, `next`, moves forward by each request (aligned first). `dealloc` frees nothing;
//! it only counts, and when every allocation has been freed `next` goes back to the start.
//! Fast and tiny, but a single long-lived allocation keeps all space after it in use.

use core::alloc::Layout;
use core::ptr::null_mut;

pub struct Bump {
    start: usize,
    end: usize,
    next: usize,
    live: usize,
}

impl Bump {
    /// Hand out `start..end`.
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end, next: start, live: 0 }
    }

    /// The next `layout.align()`-aligned address, or null when the rest is too small.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let Some(begin) = self.next.checked_next_multiple_of(layout.align()) else { return null_mut() };
        match begin.checked_add(layout.size()) {
            Some(end) if end <= self.end => {
                self.next = end;
                self.live += 1;
                begin as *mut u8
            }
            _ => null_mut(),
        }
    }

    /// Count one allocation as gone; the last one resets the whole range.
    pub fn dealloc(&mut self, _ptr: *mut u8, _layout: Layout) {
        self.live -= 1;
        if self.live == 0 {
            self.next = self.start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(16))]
    #[allow(dead_code, reason = "only its address is used")]
    struct Buffer([u8; 256]);
    static mut BUFFER: Buffer = Buffer([0; 256]);

    fn bump() -> Bump {
        let start = &raw mut BUFFER as usize;
        Bump::new(start, start + 256)
    }

    #[test_case]
    fn bump_results_are_aligned_and_do_not_overlap() {
        let mut bump = bump();
        let a = bump.alloc(Layout::from_size_align(3, 1).unwrap()) as usize;
        let b = bump.alloc(Layout::from_size_align(8, 8).unwrap()) as usize;
        let c = bump.alloc(Layout::from_size_align(1, 16).unwrap()) as usize;
        assert_eq!((b % 8, c % 16), (0, 0));
        assert!(a + 3 <= b && b + 8 <= c, "{a:#x} {b:#x} {c:#x}");
        assert!(bump.alloc(Layout::from_size_align(256, 1).unwrap()).is_null(), "the rest is too small");
    }

    #[test_case]
    fn bump_space_comes_back_when_everything_is_freed() {
        let mut bump = bump();
        let layout = Layout::from_size_align(60, 4).unwrap();
        let first = bump.alloc(layout);
        let second = bump.alloc(layout);
        bump.dealloc(first, layout);
        let third = bump.alloc(layout);
        assert_ne!(third, first, "one still live: no reuse");
        bump.dealloc(second, layout);
        bump.dealloc(third, layout);
        assert_eq!(bump.alloc(layout), first, "all freed: back to the start");
    }
}
