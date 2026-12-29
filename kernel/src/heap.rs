//! The kernel heap (step 10): `Box`, `Vec`, `String` and the rest of the `alloc` crate.
//!
//! The heap is a window of virtual memory above the direct map, [`START`] to [`START`] +
//! [`LIMIT`]. [`init`] allocates the page tables for the whole window (their PDEs then never
//! change, for step 12) and maps the first [`INITIAL`] bytes. The global allocator hands out
//! memory with a [`free_list::FreeList`]; when no free block fits, the heap grows by whole pages
//! (`frames::alloc` + `paging::map`) at its end and tries once more. Pages are never given back.
//!
//! The lock is taken with interrupts off (`sync::without_interrupts`), so neither an IRQ handler
//! nor a task switch (step 11) can run while it is held. A large growth keeps interrupts off for
//! a while: COM1 has no FIFO, so input bytes arriving then can be lost.
//!
//! A write past the mapped end hits an unmapped page and is a page fault.

#[cfg(test)]
mod bump;
mod free_list;

use core::alloc::{GlobalAlloc, Layout};
use core::fmt::{self, Write};
use core::ptr::null_mut;

use crate::frames;
use crate::paging::{self, PAGE_SIZE, WRITABLE};
use crate::sync::{without_interrupts, SpinLock};
use free_list::FreeList;

/// First heap address: the first one the direct map can never reach (768 MiB cap).
pub const START: usize = 0xF000_0000;
/// Most the heap grows to: 16 MiB, four page tables.
pub const LIMIT: usize = 16 << 20;
/// Mapped by [`init`].
pub const INITIAL: usize = 64 << 10;

const _: () = assert!(START as u64 == paging::KERNEL_BASE as u64 + paging::DIRECT_MAP_LIMIT);

struct Heap {
    list: FreeList,
    /// End of the mapped part: `START..mapped_end` has pages.
    mapped_end: usize,
}

impl Heap {
    fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let ptr = self.list.alloc(layout);
        if !ptr.is_null() {
            return ptr;
        }
        // New pages start page-aligned at the end and merge with a free block before them, so
        // `size` bytes are enough for any `align` up to a page; above, `size + align` is.
        let (size, align) = free_list::rounded(layout);
        let needed = if align > PAGE_SIZE as usize { size.saturating_add(align) } else { size };
        if !self.grow(needed) {
            return null_mut();
        }
        self.list.alloc(layout)
    }

    /// Map at least `bytes` more, whole pages. False if the window or the frames run out; frames
    /// mapped before running out still go to the free list.
    fn grow(&mut self, bytes: usize) -> bool {
        let Some(wanted) = bytes.checked_next_multiple_of(PAGE_SIZE as usize) else { return false };
        if wanted > START + LIMIT - self.mapped_end {
            return false;
        }
        let start = self.mapped_end;
        let mut end = start;
        while end < start + wanted {
            let Some(frame) = frames::alloc() else { break };
            paging::map(end as u32, frame, WRITABLE).expect("heap: page already mapped");
            end += PAGE_SIZE as usize;
        }
        if end > start {
            // SAFETY: freshly mapped pages, only the heap uses them.
            unsafe { self.list.add(start, end - start) };
            self.mapped_end = end;
        }
        end == start + wanted
    }
}

static HEAP: SpinLock<Option<Heap>> = SpinLock::new(None);

/// Whether the heap lock is held (`tasks::schedule` checks that it is not).
pub fn locked() -> bool {
    HEAP.is_locked()
}

fn with<T>(action: impl FnOnce(&mut Heap) -> T) -> Option<T> {
    without_interrupts(|| HEAP.lock().as_mut().map(action))
}

/// Reserve the page tables of the window and map the first pages. Once, by `kmain`, after
/// `paging::init`; before it every allocation fails (and the `alloc` crate panics).
pub fn init() {
    paging::reserve_tables(START as u32, (START + LIMIT) as u32, 0);
    let mut heap = Heap { list: FreeList::new(), mapped_end: START };
    assert!(heap.grow(INITIAL), "heap: no frames for the first {INITIAL} bytes");
    let mut slot = HEAP.lock();
    assert!(slot.is_none(), "heap::init called twice");
    *slot = Some(heap);
}

struct KernelHeap;

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap;

// SAFETY: blocks come from the free list, which never hands out a byte twice; `dealloc` gets the
// `Layout` of `alloc`, as `GlobalAlloc` requires of its callers.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        with(|heap| heap.alloc(layout)).unwrap_or(null_mut())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes a block from `alloc` with its layout.
        with(|heap| unsafe { heap.list.dealloc(ptr, layout) }).expect("heap: dealloc before init");
    }
}

/// Mapped bytes and the free list's numbers.
fn stats() -> (usize, free_list::Stats) {
    with(|heap| (heap.mapped_end - START, heap.list.stats())).expect("heap::init not called")
}

/// The boot line.
pub fn summary(out: &mut dyn Write) -> fmt::Result {
    let (mapped, _) = stats();
    writeln!(out, "heap: {} KiB mapped at {START:#010x}, limit {} MiB", mapped >> 10, LIMIT >> 20)
}

/// The `mem` command's heap line. Numbers first, then the printing: no lock held while writing.
pub fn report(out: &mut dyn Write) -> fmt::Result {
    let (mapped, list) = stats();
    writeln!(out, "heap: {} KiB mapped, {} bytes used, {} free blocks, largest {} bytes",
             mapped >> 10, mapped - list.free_bytes, list.blocks, list.largest)
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    use super::*;

    #[test_case]
    fn heap_box_vec_string() {
        let boxed = Box::new(0x1234_5678u32);
        assert_eq!(*boxed, 0x1234_5678);
        let address = &*boxed as *const u32 as usize;
        assert!((START..START + LIMIT).contains(&address), "{address:#x}");

        let mut numbers = Vec::with_capacity(10_000);
        for number in 0..10_000u32 {
            numbers.push(number);
        }
        assert_eq!(numbers.iter().map(|&n| n as u64).sum::<u64>(), 49_995_000);

        let mut text = String::from("heap");
        text.push_str(" works");
        assert_eq!(format!("{text}: {}", numbers.len()), "heap works: 10000");
    }

    #[test_case]
    fn heap_grows() {
        let (mapped_before, _) = stats();
        let (free_before, _) = frames::counts();
        let big: Vec<u8> = Vec::with_capacity(1 << 20);
        let (mapped_after, _) = stats();
        let (free_after, _) = frames::counts();
        assert!(mapped_after > mapped_before, "{mapped_before:#x} -> {mapped_after:#x}");
        // The page tables were reserved at init: only the new pages took frames.
        assert_eq!(free_before - free_after, (mapped_after - mapped_before) / PAGE_SIZE as usize);
        let last_page = (START + mapped_after) as u32 - PAGE_SIZE;
        assert!(paging::translate(last_page).is_some(), "new pages are mapped");
        assert_eq!(paging::translate((START + mapped_after) as u32), None, "nothing past the end");
        drop(big);
        let (_, list) = stats();
        assert!(list.largest >= 1 << 20, "the freed megabyte is one free block again");
    }

    #[test_case]
    fn heap_grows_for_an_alignment_above_a_page() {
        // Bigger than the largest free block, so the heap must grow; align 8192 takes the
        // `size + align` branch.
        let (mapped_before, list) = stats();
        let size = (list.largest + PAGE_SIZE as usize).next_multiple_of(PAGE_SIZE as usize);
        let layout = Layout::from_size_align(size, 8192).unwrap();
        // SAFETY: a valid layout; freed below with the same one.
        let ptr = unsafe { ALLOCATOR.alloc(layout) };
        let (mapped_after, _) = stats();
        assert!(!ptr.is_null() && ptr as usize % 8192 == 0, "{ptr:p}");
        assert!(mapped_after > mapped_before, "the heap grew");
        assert!(ptr as usize + size <= START + mapped_after, "inside the mapped part");
        // SAFETY: from `alloc` with `layout`.
        unsafe { ALLOCATOR.dealloc(ptr, layout) };
    }

    #[test_case]
    fn heap_too_big_fails() {
        // Straight to the allocator: through `Vec` a null would be a panic.
        let layout = Layout::from_size_align(LIMIT + 1, 8).unwrap();
        // SAFETY: a valid layout; nothing is returned to free.
        assert!(unsafe { ALLOCATOR.alloc(layout) }.is_null());
    }
}
