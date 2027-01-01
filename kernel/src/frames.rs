//! The physical frame allocator (step 8): hands out and takes back 4 KiB frames of RAM.
//!
//! Two bitmaps, one bit per frame:
//! - `used`: 1 = allocated or never free; 0 = free.
//! - `usable`: written once in [`Bitmap::build`], 1 = this frame may ever be handed out. `free`
//!   checks it, so freeing a reserved frame or one with no RAM behind it is caught.
//!
//! The bitmap is built "used wins": everything used, the memory map's available entries freed
//! (whole frames only), then every other entry and every reserved range used again. So an overlap
//! can only make a frame reserved. Reserved: the first 1 MiB, the kernel image (`.bss` included:
//! the boot stack and these bitmaps), and every part of the Multiboot information.
//!
//! The global allocator is behind a lock, taken with interrupts off (step 10), and never used from
//! an interrupt handler. From step 9 not from an exception handler either: a page-fault handler
//! that allocates could interrupt code that holds the lock.

use core::fmt::{self, Write};

use crate::multiboot::{self, Info, Range, Region};
use crate::sync::{without_interrupts, SpinLock};

pub const FRAME_SIZE: usize = 4096;
/// Frames in 4 GiB, the most a 32-bit physical address reaches.
const MAX_FRAMES: usize = 1 << 20;
const MAX_WORDS: usize = MAX_FRAMES / 32;
const FOUR_GIB: u64 = 1 << 32;
const ONE_MIB: u64 = 0x10_0000;

/// One frame, by its physical address (4 KiB aligned).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame(u32);

impl Frame {
    /// The frame that holds `address`.
    pub const fn containing(address: u32) -> Frame {
        Frame(address & !(FRAME_SIZE as u32 - 1))
    }

    pub const fn address(self) -> u32 {
        self.0
    }

    const fn index(self) -> usize {
        self.0 as usize / FRAME_SIZE
    }

    #[cfg(test)]
    pub const fn range(self) -> Range {
        Range::sized(self.0 as u64, FRAME_SIZE as u64)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FreeError {
    /// Reserved, no RAM, or past the bitmap: never handed out.
    NotUsable,
    /// Freed twice.
    AlreadyFree,
}

pub struct Bitmap<'a> {
    used: &'a mut [u32],
    usable: &'a mut [u32],
    /// No free frame below the 32-bit value `next`.
    next: usize,
    free: usize,
    total: usize,
}

impl<'a> Bitmap<'a> {
    /// Build from the memory map and the reserved ranges. Only the 32-bit values up to the highest
    /// available frame are used; frames past them count as used.
    pub fn build(used: &'a mut [u32], usable: &'a mut [u32], regions: impl Iterator<Item = Region> + Clone,
                 reserved: impl Iterator<Item = Range>) -> Self {
        // An entry at or above 4 GiB would make every word active for nothing.
        let frames = regions.clone()
            .filter(|region| region.is_available() && region.range.start < FOUR_GIB)
            .map(|region| inside(region.range).1)
            .max()
            .unwrap_or(0);
        let words = frames.div_ceil(32).clamp(1, used.len().min(usable.len()));
        let (used, _) = used.split_at_mut(words);
        let (usable, _) = usable.split_at_mut(words);

        used.fill(!0);
        for region in regions.clone().filter(Region::is_available) {
            let (from, to) = inside(region.range);
            fill(used, from, to, false);
        }
        for region in regions.filter(|region| !region.is_available()) {
            let (from, to) = touching(region.range);
            fill(used, from, to, true);
        }
        for range in reserved {
            let (from, to) = touching(range);
            fill(used, from, to, true);
        }
        let mut total = 0;
        for (usable, used) in usable.iter_mut().zip(used.iter()) {
            *usable = !*used;
            total += usable.count_ones() as usize;
        }
        Bitmap { used, usable, next: 0, free: total, total }
    }

    /// The lowest free frame, or `None` when all are used.
    pub fn alloc(&mut self) -> Option<Frame> {
        for index in self.next..self.used.len() {
            let word = self.used[index];
            if word != !0 {
                let bit = (!word).trailing_zeros() as usize;
                self.used[index] = word | 1 << bit;
                self.free -= 1;
                self.next = index;
                return Some(Frame(((index * 32 + bit) * FRAME_SIZE) as u32));
            }
        }
        self.next = self.used.len();
        None
    }

    pub fn free_checked(&mut self, frame: Frame) -> Result<(), FreeError> {
        let (word, bit) = (frame.index() / 32, frame.index() % 32);
        if word >= self.usable.len() || self.usable[word] & 1 << bit == 0 {
            return Err(FreeError::NotUsable);
        }
        if self.used[word] & 1 << bit == 0 {
            return Err(FreeError::AlreadyFree);
        }
        self.used[word] &= !(1 << bit);
        self.free += 1;
        self.next = self.next.min(word);
        Ok(())
    }

    pub fn free_count(&self) -> usize {
        self.free
    }

    /// Frames that may be handed out: free plus allocated.
    pub fn total_count(&self) -> usize {
        self.total
    }

    /// 32-bit values in use, one per 32 frames.
    #[cfg(test)]
    pub fn words(&self) -> usize {
        self.used.len()
    }
}

/// Frames fully inside `range` (an available entry loses its partial frames), clipped at 4 GiB.
fn inside(range: Range) -> (usize, usize) {
    let end = range.end.min(FOUR_GIB);
    let from = range.start.div_ceil(FRAME_SIZE as u64);
    let to = end / FRAME_SIZE as u64;
    (from.min(to) as usize, to as usize)
}

/// Frames `range` touches, clipped at 4 GiB.
fn touching(range: Range) -> (usize, usize) {
    let end = range.end.min(FOUR_GIB);
    let from = range.start / FRAME_SIZE as u64;
    let to = end.div_ceil(FRAME_SIZE as u64);
    (from.min(to) as usize, to as usize)
}

/// Set or clear bits `from..to`, whole 32-bit values at a time where possible; bits past the end of `words` ignored.
fn fill(words: &mut [u32], from: usize, to: usize, set: bool) {
    let to = to.min(words.len() * 32);
    let mut index = from;
    while index < to {
        let (word, bit) = (index / 32, index % 32);
        let count = (32 - bit).min(to - index);
        let mask = if count == 32 { !0 } else { ((1u32 << count) - 1) << bit };
        if set {
            words[word] |= mask;
        } else {
            words[word] &= !mask;
        }
        index += count;
    }
}

// --- The global allocator ---

struct Memory {
    bitmap: Bitmap<'static>,
    info: Info,
}

static MEMORY: SpinLock<Option<Memory>> = SpinLock::new(None);

/// Whether the frames lock is held (`tasks::schedule` checks that it is not).
pub fn locked() -> bool {
    MEMORY.is_locked()
}

/// The bitmaps, sized for 4 GiB (128 KiB each, in `.bss`, so part of the reserved kernel image).
/// Only [`init`] touches them, once, and hands them to the [`Bitmap`] behind [`MEMORY`].
static mut USED: [u32; MAX_WORDS] = [0; MAX_WORDS];
static mut USABLE: [u32; MAX_WORDS] = [0; MAX_WORDS];

unsafe extern "C" {
    /// From `linker.ld`: `.boot` (physical, low) and the high sections (virtual), which follow it.
    static __boot_start: u8;
    static __kernel_end: u8;
}

/// The kernel image, physical: from `.boot` to the end of `.bss`. This is the one place that
/// converts the high symbol.
pub fn kernel_range() -> Range {
    let start = &raw const __boot_start as u32;
    let end = crate::paging::virt_to_phys(&raw const __kernel_end as u32);
    Range { start: start as u64, end: end as u64 }
}

/// Ranges that are never handed out besides the MBI's own: the first 1 MiB, the kernel image, and
/// RAM past what the direct map covers (the kernel could not reach those frames).
fn fixed_reserved() -> [Range; 3] {
    [Range { start: 0, end: ONE_MIB }, kernel_range(), Range { start: crate::paging::DIRECT_MAP_LIMIT, end: FOUR_GIB }]
}

/// Read the memory map and build the allocator. Called once, by `kmain`, with paging off.
///
/// # Safety
/// `multiboot_info` must be the address of the MBI the loader gave.
pub unsafe fn init(multiboot_info: u32) {
    let info = unsafe { Info::parse(multiboot_info) };
    assert!(!info.regions().is_empty(), "Multiboot: no memory map and no mem_upper (flags {:#x})", info.flags);
    // Interrupts are still off here (before `sti` in `kmain`), so the plain lock is enough.
    let mut memory = MEMORY.lock();
    assert!(memory.is_none(), "frames::init called twice");
    // SAFETY: the only references to the bitmaps, made once (checked just above).
    let (used, usable) = unsafe { (&mut *&raw mut USED, &mut *&raw mut USABLE) };
    let regions = unsafe { multiboot::memory_map(multiboot_info) };
    let reserved = fixed_reserved().into_iter().chain(info.reserved().iter().copied());
    let bitmap = Bitmap::build(used, usable, regions, reserved);
    *memory = Some(Memory { bitmap, info });
}

/// Every public function goes through here: the lock is held with interrupts off (`sync`).
fn with<T>(action: impl FnOnce(&mut Memory) -> T) -> T {
    without_interrupts(|| action(MEMORY.lock().as_mut().expect("frames::init not called")))
}

/// The end of the highest available frame (whole frames, below 4 GiB): where the direct map ends.
pub fn available_end() -> u64 {
    with(|memory| {
        memory.info.regions().iter()
            .filter(|region| region.is_available() && region.range.start < FOUR_GIB)
            .map(|region| (inside(region.range).1 * FRAME_SIZE) as u64)
            .max()
            .unwrap_or(0)
    })
}

/// The Multiboot modules: a copy, and how many there are. A copy, not a `Vec`: the heap may take
/// this lock when it grows. Unused since step 13f (the files are on a disk), kept for a later module.
#[allow(dead_code)]
pub fn modules() -> ([multiboot::Module; multiboot::MAX_MODULES], usize) {
    with(|memory| {
        let modules = memory.info.modules();
        let mut copy = [multiboot::Module::EMPTY; multiboot::MAX_MODULES];
        copy[..modules.len()].copy_from_slice(modules);
        (copy, modules.len())
    })
}

/// A free frame, not zeroed; `None` when memory is full.
pub fn alloc() -> Option<Frame> {
    with(|memory| memory.bitmap.alloc())
}

/// Give a frame back. A frame that was never handed out, or is freed twice, is a kernel bug.
pub fn free(frame: Frame) {
    if let Err(error) = with(|memory| memory.bitmap.free_checked(frame)) {
        panic!("frames::free({:#010x}): {error:?}", frame.address());
    }
}

/// (free, total) frames.
pub fn counts() -> (usize, usize) {
    with(|memory| (memory.bitmap.free_count(), memory.bitmap.total_count()))
}

/// The boot line and the `mem` command's first line: usable MiB = total frames / 256.
pub fn summary(out: &mut dyn Write) -> fmt::Result {
    let (free, total) = counts();
    writeln!(out, "frames: {free} free of {total} ({} MiB usable)", total * FRAME_SIZE / 0x10_0000)
}

/// The `mem` command: the summary, then the memory map as the loader gave it.
pub fn report(out: &mut dyn Write) -> fmt::Result {
    summary(out)?;
    with(|memory| {
        for region in memory.info.regions() {
            writeln!(out, "{:#010x}-{:#010x} {}", region.range.start, region.range.end - 1, region.kind_name())?;
        }
        if memory.info.dropped_regions > 0 {
            writeln!(out, "({} more entries not shown)", memory.info.dropped_regions)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(start: u64, end: u64, kind: u32) -> Region {
        Region { range: Range { start, end }, kind }
    }

    /// 128 frames of address space (8 values given, 3 used): two available entries, the second not
    /// aligned; a reserved entry over frame 16; a reserved range touching frame 32; an available
    /// entry above 4 GiB that must not make all values active.
    fn small<'a>(used: &'a mut [u32; 8], usable: &'a mut [u32; 8]) -> Bitmap<'a> {
        let regions = [
            region(0, 0x4_0000, 1),
            region(0x4_0800, 0x6_0000, 1),
            region(0x1_0000, 0x1_1000, 2),
            region(FOUR_GIB, FOUR_GIB + 0x10_0000, 1), // above 4 GiB: ignored
        ];
        let reserved = [Range { start: 0x2_0000, end: 0x2_0001 }];
        Bitmap::build(used, usable, regions.into_iter(), reserved.into_iter())
    }

    #[test_case]
    fn the_bitmap_keeps_reserved_frames_and_partial_frames_out() {
        let (mut used, mut usable) = ([0; 8], [0; 8]);
        let bitmap = small(&mut used, &mut usable);
        assert_eq!(bitmap.words(), 3); // frames up to 0x60 = 96: three words, not eight
        // 64 - frame 16 - frame 32, plus 0x41..0x60 (frame 0x40 is partial).
        assert_eq!(bitmap.total_count(), 62 + 31);
        assert_eq!(bitmap.free_count(), bitmap.total_count());
    }

    #[test_case]
    fn frames_come_lowest_first_until_none_are_left() {
        let (mut used, mut usable) = ([0; 8], [0; 8]);
        let mut bitmap = small(&mut used, &mut usable);
        assert_eq!(bitmap.alloc(), Some(Frame(0)));
        assert_eq!(bitmap.alloc(), Some(Frame(0x1000)));
        let mut count = 2;
        while let Some(frame) = bitmap.alloc() {
            assert!(![0x10, 0x20, 0x40].contains(&frame.index()), "{frame:?}");
            assert!(frame.index() < 0x60, "{frame:?}");
            count += 1;
        }
        assert_eq!(count, 93);
        assert_eq!(bitmap.free_count(), 0);
        bitmap.free_checked(Frame(0x5000)).unwrap();
        assert_eq!(bitmap.free_count(), 1);
        assert_eq!(bitmap.alloc(), Some(Frame(0x5000)));
        assert_eq!(bitmap.alloc(), None);
    }

    #[test_case]
    fn a_bad_free_is_refused() {
        let (mut used, mut usable) = ([0; 8], [0; 8]);
        let mut bitmap = small(&mut used, &mut usable);
        let frame = bitmap.alloc().unwrap();
        assert_eq!(bitmap.free_checked(frame), Ok(()));
        assert_eq!(bitmap.free_checked(frame), Err(FreeError::AlreadyFree));
        assert_eq!(bitmap.free_checked(Frame::containing(0x1_0800)), Err(FreeError::NotUsable)); // mmap reserved
        assert_eq!(bitmap.free_checked(Frame::containing(0x2_0000)), Err(FreeError::NotUsable)); // reserved range
        assert_eq!(bitmap.free_checked(Frame::containing(0x10_0000)), Err(FreeError::NotUsable)); // past the values in use
        assert_eq!(bitmap.free_count(), bitmap.total_count());
    }

    #[test_case]
    fn fill_handles_partial_and_whole_words() {
        let mut words = [0u32; 3];
        fill(&mut words, 30, 66, true);
        assert_eq!(words, [0xC000_0000, !0, 0x3]);
        fill(&mut words, 31, 200, false);
        assert_eq!(words, [0x4000_0000, 0, 0]);
    }

    /// The real allocator: take every free frame, check none is reserved, give them all back. The
    /// list of taken frames lives in the frames themselves (no heap): each one's first word holds
    /// the previous frame's address. Frame 0 is never handed out, so 0 ends the list.
    #[test_case]
    fn the_real_allocator_never_returns_a_reserved_frame() {
        let mut guard = MEMORY.lock();
        let memory = guard.as_mut().expect("frames::init runs before the tests");
        let before = memory.bitmap.free_count();
        assert!(before > 1000, "only {before} free frames");
        let mut last = 0u32;
        let mut count = 0;
        while let Some(frame) = memory.bitmap.alloc() {
            let range = frame.range();
            for reserved in fixed_reserved().iter().chain(memory.info.reserved()) {
                assert!(!range.overlaps(reserved), "{frame:?} in reserved {reserved:?}");
            }
            let regions = memory.info.regions();
            assert!(regions.iter().any(|region| region.is_available() && region.range.contains(&range)),
                    "{frame:?} outside every available entry");
            assert!(!regions.iter().any(|region| !region.is_available() && region.range.overlaps(&range)),
                    "{frame:?} in a reserved entry");
            // SAFETY: the frame is free RAM that nothing else uses, in the direct map.
            let virtual_address = crate::paging::phys_to_virt(frame.address());
            unsafe { core::ptr::write_volatile(virtual_address as usize as *mut u32, last) };
            last = frame.address();
            count += 1;
        }
        assert_eq!(count, before);
        assert_eq!(memory.bitmap.free_count(), 0);
        while last != 0 {
            let previous = unsafe { core::ptr::read_volatile(crate::paging::phys_to_virt(last) as usize as *const u32) };
            memory.bitmap.free_checked(Frame(last)).unwrap();
            last = previous;
            count -= 1;
        }
        assert_eq!(count, 0);
        assert_eq!(memory.bitmap.free_count(), before);
    }
}
