//! The free list allocator (step 10): the kernel's global allocator works through this.
//!
//! Every free block holds a [`Node`] in its first 8 bytes: its size and a pointer to the next free
//! block. The list is sorted by address, so freeing finds both neighbours in one walk and merges
//! with them (coalescing); without that the heap would split into ever smaller pieces.
//!
//! Rule for every size and address: a block starts on a multiple of 8 and is a multiple of 8 long,
//! at least 8. So [`rounded`] makes the alignment at least 8 and rounds the size up to 8, the same
//! in `alloc` and `dealloc`, and a gap in front of an aligned start is 0 or at least 8 bytes: it can
//! always stay free as a block of its own.
//!
//! Used blocks have no header: `dealloc` gets the same `Layout` as `alloc`, so the rounded size is
//! known again.

use core::alloc::Layout;
use core::ptr::null_mut;

/// The smallest block, and the unit of every size and address: one [`Node`].
pub const UNIT: usize = 8;

struct Node {
    size: usize,
    next: *mut Node,
}

const _: () = assert!(size_of::<Node>() == UNIT);

pub struct FreeList {
    head: *mut Node,
}

// SAFETY: the list owns the memory its nodes point to; the kernel keeps it behind a lock.
unsafe impl Send for FreeList {}

/// What the `mem` command shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub free_bytes: usize,
    pub blocks: usize,
    pub largest: usize,
}

/// (size, align) of a request, by the rule at the top.
pub fn rounded(layout: Layout) -> (usize, usize) {
    (layout.size().max(1).next_multiple_of(UNIT), layout.align().max(UNIT))
}

impl FreeList {
    pub const fn new() -> Self {
        Self { head: null_mut() }
    }

    /// Give the list the memory `start..start + size`, as if it had been allocated and freed.
    ///
    /// # Safety
    /// The range must be unused, writable memory that nothing else will use; `start` and `size`
    /// multiples of [`UNIT`].
    pub unsafe fn add(&mut self, start: usize, size: usize) {
        assert!(start % UNIT == 0 && size % UNIT == 0 && size > 0, "free_list: bad range {start:#x}+{size:#x}");
        unsafe { self.insert(start, size) };
    }

    /// First fit: the first free block with room for an aligned start. Null when none fits.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = rounded(layout);
        // `previous` is the pointer that points at `node`: `head` or the `next` of the block before.
        let mut previous: *mut *mut Node = &raw mut self.head;
        // SAFETY: every node in the list lies in its own free block, given by `add` or `dealloc`.
        unsafe {
            while !(*previous).is_null() {
                let node = *previous;
                let start = node as usize;
                let end = start + (*node).size;
                if let Some(begin) = start.checked_next_multiple_of(align)
                    && let Some(finish) = begin.checked_add(size)
                    && finish <= end
                {
                    // The block splits into: front gap (stays free in `node`), the allocation, back
                    // rest (a new node). Both gaps are multiples of 8, so 0 or big enough.
                    let mut link = (*node).next;
                    if finish < end {
                        let back = finish as *mut Node;
                        back.write(Node { size: end - finish, next: link });
                        link = back;
                    }
                    if begin > start {
                        (*node).size = begin - start;
                        (*node).next = link;
                    } else {
                        *previous = link;
                    }
                    return begin as *mut u8;
                }
                previous = &raw mut (*node).next;
            }
        }
        null_mut()
    }

    /// Give back a block from [`alloc`](Self::alloc), with the same `layout`.
    ///
    /// # Safety
    /// `ptr` came from `alloc` on this list with this `layout`, and is not used any more.
    pub unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        unsafe { self.insert(ptr as usize, rounded(layout).0) };
    }

    /// Put `start..start + size` into the list at its sorted place, merged with touching neighbours.
    unsafe fn insert(&mut self, start: usize, size: usize) {
        let end = start + size;
        let mut before: *mut Node = null_mut();
        let mut after = self.head;
        // SAFETY: as in `alloc`; the new block's memory is the caller's to give.
        unsafe {
            while !after.is_null() && (after as usize) < start {
                before = after;
                after = (*after).next;
            }
            // A freed block overlapping a free one: a double free or a wrong `Layout`.
            debug_assert!(before.is_null() || before as usize + (*before).size <= start, "free_list: {start:#x} is already free");
            debug_assert!(after.is_null() || end <= after as usize, "free_list: {start:#x}+{size:#x} overlaps a free block");

            let (size, next) = if !after.is_null() && after as usize == end {
                (size + (*after).size, (*after).next)
            } else {
                (size, after)
            };
            if !before.is_null() && before as usize + (*before).size == start {
                (*before).size += size;
                (*before).next = next;
            } else {
                let node = start as *mut Node;
                node.write(Node { size, next });
                if before.is_null() {
                    self.head = node;
                } else {
                    (*before).next = node;
                }
            }
        }
    }

    pub fn stats(&self) -> Stats {
        let mut stats = Stats::default();
        let mut node = self.head;
        // SAFETY: as in `alloc`.
        unsafe {
            while !node.is_null() {
                stats.free_bytes += (*node).size;
                stats.blocks += 1;
                stats.largest = stats.largest.max((*node).size);
                node = (*node).next;
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: usize = 64 * 1024;

    #[repr(align(4096))]
    #[allow(dead_code, reason = "only its address is used")]
    struct Buffer([u8; SIZE]);
    static mut BUFFER: Buffer = Buffer([0; SIZE]);

    /// A list over the whole static buffer (the tests run one at a time).
    fn list(size: usize) -> (FreeList, usize) {
        let start = &raw mut BUFFER as usize;
        let mut list = FreeList::new();
        // SAFETY: only the running test uses the buffer.
        unsafe { list.add(start, size) };
        (list, start)
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    fn one_block(size: usize) -> Stats {
        Stats { free_bytes: size, blocks: 1, largest: size }
    }

    #[test_case]
    fn free_list_alignment() {
        let (mut list, start) = list(SIZE);
        for align in [1, 8, 16, 4096] {
            // Size 1 first, so the next start is not already aligned by accident.
            let _ = list.alloc(layout(1, 1));
            let ptr = list.alloc(layout(24, align)) as usize;
            assert!(ptr != 0 && ptr % align.max(UNIT) == 0, "align {align}: {ptr:#x}");
            assert!(ptr >= start && ptr + 24 <= start + SIZE);
        }
    }

    #[test_case]
    fn free_list_reuse() {
        let (mut list, _) = list(SIZE);
        let a = list.alloc(layout(40, 8));
        // SAFETY: `a` came from this list with this layout.
        unsafe { list.dealloc(a, layout(40, 8)) };
        assert_eq!(list.alloc(layout(40, 8)), a);
    }

    #[test_case]
    fn free_list_coalesce() {
        let (mut list, _) = list(SIZE);
        let l = layout(100, 4);
        let (a, b, c) = (list.alloc(l), list.alloc(l), list.alloc(l));
        // SAFETY: each came from this list with `l`.
        unsafe {
            list.dealloc(a, l);
            list.dealloc(c, l); // c merges with the rest behind it
            assert_eq!(list.stats().blocks, 2, "a, and c + rest; b between them");
            list.dealloc(b, l); // b merges with both
        }
        assert_eq!(list.stats(), one_block(SIZE));
    }

    #[test_case]
    fn free_list_split() {
        let (mut list, start) = list(SIZE);
        let small = list.alloc(layout(10, 1));
        assert_eq!(small as usize, start);
        assert_eq!(list.stats(), one_block(SIZE - 16), "10 rounds up to 16; the rest stays one block");
        // An aligned request leaves a front gap as a block of its own.
        let page = list.alloc(layout(8, 4096));
        assert_eq!(page as usize, start + 4096);
        let stats = list.stats();
        assert_eq!((stats.blocks, stats.free_bytes), (2, SIZE - 16 - 8));
    }

    #[test_case]
    fn free_list_full() {
        // 8 bytes into the page-aligned buffer, so no address in it is 2048-aligned.
        let mut list = FreeList::new();
        // SAFETY: only the running test uses the buffer.
        unsafe { list.add(&raw mut BUFFER as usize + 8, 1024) };
        let before = list.stats();
        assert!(list.alloc(layout(1025, 1)).is_null());
        assert!(list.alloc(layout(1024, 2048)).is_null(), "fits in size, not aligned");
        assert_eq!(list.stats(), before, "a failed request changes nothing");
        assert!(!list.alloc(layout(1024, 8)).is_null(), "exactly the whole block");
        assert_eq!(list.stats(), Stats::default());
    }

    #[test_case]
    fn free_list_pattern() {
        const COUNT: usize = 200;
        let (mut list, _) = list(SIZE);
        let mut blocks = [(null_mut::<u8>(), layout(1, 1)); COUNT];
        let mut seed: u32 = 12345;
        let mut random = move || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as usize
        };
        for (index, block) in blocks.iter_mut().enumerate() {
            let l = layout(1 + random() % 200, 1 << (random() % 7));
            let ptr = list.alloc(l);
            assert!(!ptr.is_null(), "allocation {index} of {l:?}");
            // SAFETY: a fresh block of `l.size()` bytes.
            unsafe { ptr.write_bytes(index as u8, l.size()) };
            *block = (ptr, l);
        }
        // Odd ones first, then the even ones backwards: merges from both sides.
        let order = (1..COUNT).step_by(2).chain((0..COUNT).step_by(2).rev());
        for index in order {
            let (ptr, l) = blocks[index];
            // SAFETY: still ours; nothing else wrote it if blocks do not overlap.
            let bytes = unsafe { core::slice::from_raw_parts(ptr, l.size()) };
            assert!(bytes.iter().all(|&byte| byte == index as u8), "block {index} was overwritten");
            // SAFETY: from this list with `l`.
            unsafe { list.dealloc(ptr, l) };
        }
        assert_eq!(list.stats(), one_block(SIZE));
    }
}
