//! Paging (step 9): the kernel's page directory, the direct map, and mapping single pages.
//!
//! Two levels, 4 KiB pages (the 486 has no 4 MiB pages): CR3 holds the physical address of a page
//! directory (PD) of 1024 entries, each pointing to a page table (PT) of 1024 entries, each
//! mapping one page to a frame. A virtual address splits into PD index (bits 31-22), PT index
//! (21-12) and offset (11-0).
//!
//! The boot stub (`boot.rs`) maps physical 0-4 MiB at 0 and at 0xC0000000. [`init`] builds the
//! kernel's own PD from frames and switches to it:
//! - the direct map: physical 0 up to the end of the highest available frame (every type: VGA has
//!   no memory map entry) at 0xC0000000 + physical, at most [`DIRECT_MAP_LIMIT`];
//! - the kernel's `.text` and `.rodata` read-only (CR0.WP makes ring 0 respect it);
//! - the guard page below the boot stack not present;
//! - nothing below 0xC0000000: the low identity mapping is gone, user space starts empty.
//!
//! The kernel image lies inside the direct map at its linked address, so it has one mapping only.

use core::arch::asm;

use crate::frames::{self, Frame};
use crate::sync::{without_interrupts, SpinLock};

/// Virtual = physical + this, for the kernel and the direct map.
pub const KERNEL_BASE: u32 = 0xC000_0000;
/// The most RAM the direct map covers: 768 MiB, so 0xF0000000 and up stays free (heap, stacks).
pub const DIRECT_MAP_LIMIT: u64 = 768 << 20;
pub const PAGE_SIZE: u32 = 4096;
const ENTRIES: usize = 1024;
/// The boot page table maps physical 0-4 MiB: the new tables must lie there to be written.
const BOOT_MAPPED: u32 = 4 << 20;

/// Page directory and page table entry flags.
pub const PRESENT: u32 = 1 << 0;
pub const WRITABLE: u32 = 1 << 1;
pub const USER: u32 = 1 << 2;
const FLAGS: u32 = 0xFFF;

/// The virtual address of a physical one, through the direct map.
pub const fn phys_to_virt(physical: u32) -> u32 {
    physical + KERNEL_BASE
}

/// The physical address of a direct-map (or kernel image) address.
pub const fn virt_to_phys(virtual_address: u32) -> u32 {
    virtual_address - KERNEL_BASE
}

unsafe extern "C" {
    static __text_start: u8;
    static __rodata_end: u8;
    static __guard_page: u8;
}

/// The guard page below the boot stack (virtual).
pub fn guard_page() -> u32 {
    &raw const __guard_page as u32
}

/// The kernel's read-only pages (virtual): `.text` and `.rodata`.
fn read_only() -> core::ops::Range<u32> {
    (&raw const __text_start as u32)..(&raw const __rodata_end as u32)
}

struct Paging {
    /// Physical address of the kernel page directory (what CR3 holds).
    directory: u32,
    /// Physical end of the direct map.
    direct_end: u32,
}

static PAGING: SpinLock<Option<Paging>> = SpinLock::new(None);

/// Whether the paging lock is held (`tasks::schedule` checks that it is not).
pub fn locked() -> bool {
    PAGING.is_locked()
}

/// Every public function after `init` goes through here: the lock is held with interrupts off
/// (`sync`).
fn with<T>(action: impl FnOnce(&Paging) -> T) -> T {
    without_interrupts(|| action(PAGING.lock().as_ref().expect("paging::init not called")))
}

/// A page directory or table, by its physical address, seen through the direct map.
///
/// # Safety
/// `physical` must be a page table or directory frame, mapped (boot mapping or direct map).
unsafe fn table(physical: u32) -> &'static mut [u32; ENTRIES] {
    unsafe { &mut *(phys_to_virt(physical) as usize as *mut [u32; ENTRIES]) }
}

/// A zeroed frame for a table. During [`init`] it must lie in the boot mapping.
fn new_table(during_init: bool) -> u32 {
    try_new_table(during_init).expect("paging: out of frames for page tables")
}

/// [`new_table`], or `None` when no frame is free: for a user page table, which a program's load
/// asks for (`map` gives [`MapError::OutOfMemory`]), not a kernel bug.
fn try_new_table(during_init: bool) -> Option<u32> {
    let frame = frames::alloc()?;
    let physical = frame.address();
    assert!(!during_init || physical + PAGE_SIZE <= BOOT_MAPPED,
            "paging: page table frame {physical:#x} above 4 MiB (not in the boot mapping)");
    // SAFETY: a fresh frame, mapped by the boot mapping (during init) or the direct map.
    // `write_bytes` (memset), not `fill`: the debug build runs `fill` per element, slowly.
    unsafe { core::ptr::write_bytes(phys_to_virt(physical) as usize as *mut u8, 0, PAGE_SIZE as usize) };
    Some(physical)
}

pub fn cr3() -> u32 {
    let value: u32;
    // SAFETY: reading CR3 has no side effect.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Build the kernel page directory and switch to it. Once, by `kmain`, after `frames::init`, with
/// interrupts off. Returns the physical end of the direct map.
pub fn init() -> u32 {
    let direct_end = frames::available_end().min(DIRECT_MAP_LIMIT) as u32;
    let pages = (direct_end / PAGE_SIZE) as usize;
    let read_only = read_only();
    let guard = guard_page();

    let directory = new_table(true);
    // SAFETY: just allocated, in the boot mapping.
    let pd = unsafe { table(directory) };
    // Plain `while` loops: about 8200 entries for 32 MiB, and the debug build (opt-level 0) makes
    // iterator adapters cost hundreds of instructions each, which the boot recording shows.
    let (read_only_start, read_only_end) = (read_only.start, read_only.end);
    let mut page = 0;
    while page < pages {
        let physical_table = new_table(true);
        // SAFETY: just allocated, in the boot mapping.
        let pt = unsafe { table(physical_table) };
        let mut slot = 0;
        while slot < ENTRIES && page < pages {
            let physical = page as u32 * PAGE_SIZE;
            let virtual_address = physical + KERNEL_BASE;
            pt[slot] = if virtual_address == guard {
                0
            } else if virtual_address >= read_only_start && virtual_address < read_only_end {
                physical | PRESENT
            } else {
                physical | PRESENT | WRITABLE
            };
            slot += 1;
            page += 1;
        }
        pd[(KERNEL_BASE as usize >> 22) + (page - 1) / ENTRIES] = physical_table | PRESENT | WRITABLE;
    }

    // SAFETY: the new directory maps the kernel at the same virtual addresses as the boot one, so
    // the code, stack and statics stay where they are; only the low identity mapping goes.
    unsafe { asm!("mov cr3, {}", in(reg) directory, options(nostack, preserves_flags)) };
    // The double-fault task switch loads CR3 from its TSS, and its `iret` back from the main TSS.
    crate::tss::set_cr3(directory);
    *PAGING.lock() = Some(Paging { directory, direct_end });
    // A kernel-half page for the paging tests (`map` adds no kernel PT any more, step 13).
    #[cfg(test)]
    reserve_tables(tests::PLACE, tests::PLACE + PAGE_SIZE, 0);
    direct_end
}

/// Physical address of the kernel page directory: CR3 of task 0 and every kernel task.
pub fn kernel_directory() -> u32 {
    with(|paging| paging.directory)
}

/// A new page directory for a process (step 13): the kernel half (PDEs 768-1023) copied from the
/// kernel PD, so every PD sees the same kernel page tables; the user half empty. `None` when out
/// of frames.
pub fn new_directory() -> Option<u32> {
    with(|paging| {
        let frame = frames::alloc()?;
        let physical = frame.address();
        // SAFETY: a fresh frame in the direct map; the kernel PD too.
        let (new, kernel) = unsafe { (table(physical), table(paging.directory)) };
        let first_kernel = KERNEL_BASE as usize >> 22;
        new[..first_kernel].fill(0);
        new[first_kernel..].copy_from_slice(&kernel[first_kernel..]);
        Some(physical)
    })
}

/// Free a process PD made by [`new_directory`]. Its user PTs must be gone ([`free_user_tables`])
/// and it must not be in CR3.
pub fn free_directory(directory: u32) {
    debug_assert_ne!(directory & !FLAGS, cr3() & !FLAGS, "paging: freeing the PD in CR3");
    // SAFETY: a PD frame, in the direct map.
    debug_assert!(unsafe { table(directory) }[..KERNEL_BASE as usize >> 22].iter().all(|&pde| pde == 0),
                  "paging: freeing a PD that still has user page tables");
    frames::free(Frame::containing(directory));
}

/// Free every user page table of the current PD and clear its PDEs; the pages in them must be
/// unmapped already. Then reload CR3, so no stale entry is left in the TLB.
pub fn free_user_tables() {
    with(|_| {
        // SAFETY: CR3 holds the current PD; it and its tables are in the direct map.
        let pd = unsafe { table(cr3() & !FLAGS) };
        for pde in &mut pd[..KERNEL_BASE as usize >> 22] {
            if *pde & PRESENT != 0 {
                frames::free(Frame::containing(*pde & !FLAGS));
                *pde = 0;
            }
        }
        // SAFETY: the same PD again; the kernel half is unchanged.
        unsafe { asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack, preserves_flags)) };
    })
}

/// Load `directory` into CR3. Interrupts off (`tasks::schedule`); its kernel half is the kernel's.
pub fn load(directory: u32) {
    // SAFETY: a PD from `new_directory` or the kernel PD: the kernel half, where the code, stacks
    // and statics are, is the same in all of them.
    unsafe { asm!("mov cr3, {}", in(reg) directory, options(nostack, preserves_flags)) };
}

/// The physical address `virtual_address` maps to, and its entry's flags; `None` if not mapped.
pub fn translate(virtual_address: u32) -> Option<(u32, u32)> {
    // SAFETY: CR3 holds the current page directory; its tables are in the direct map.
    let pde = unsafe { table(cr3() & !FLAGS) }[virtual_address as usize >> 22];
    if pde & PRESENT == 0 {
        return None;
    }
    // SAFETY: a present PDE points to a page table frame.
    let pte = unsafe { table(pde & !FLAGS) }[(virtual_address as usize >> 12) & (ENTRIES - 1)];
    if pte & PRESENT == 0 {
        return None;
    }
    // Only P, R/W, U/S: the CPU also sets accessed and dirty bits.
    Some(((pte & !FLAGS) | (virtual_address & FLAGS), pte & (PRESENT | WRITABLE | USER)))
}

/// Whether ring 3 may access the page at `virtual_address` (and write it, if `writable`): present
/// with U/S (and R/W) in both its PDE and its PTE. For checking syscall pointers (step 12).
pub fn user_page(virtual_address: u32, writable: bool) -> bool {
    let need = PRESENT | USER | if writable { WRITABLE } else { 0 };
    // SAFETY: CR3 holds the current page directory; its tables are in the direct map.
    let pde = unsafe { table(cr3() & !FLAGS) }[virtual_address as usize >> 22];
    if pde & need != need {
        return false;
    }
    // SAFETY: a present PDE points to a page table frame.
    let pte = unsafe { table(pde & !FLAGS) }[(virtual_address as usize >> 12) & (ENTRIES - 1)];
    pte & need == need
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    AlreadyMapped,
    NotMapped,
    /// Inside the direct map: those pages are fixed.
    DirectMap,
    /// In the kernel half, where no page table was reserved (step 13): a PT added now would be
    /// missing from every process PD, which copied the kernel PDEs when it was made.
    NoTable,
    /// No free frame for the user page table the page needs.
    OutOfMemory,
}

fn check_outside_direct_map(paging: &Paging, page: u32) -> Result<(), MapError> {
    if page >= KERNEL_BASE && page < phys_to_virt(paging.direct_end) {
        return Err(MapError::DirectMap);
    }
    Ok(())
}

/// Allocate the page tables for `start..end` now, before any page there is mapped. Their PDEs then
/// never change, so a copy of the kernel's PDEs (each process PD, step 13) stays right, and the
/// free-frame count does not move when pages come and go. The heap and the task stacks reserve
/// their windows this way (`flags` 0). `unmap` keeps a PT.
pub fn reserve_tables(start: u32, end: u32, flags: u32) {
    with(|paging| {
        // SAFETY: the kernel PD is in the direct map.
        let pd = unsafe { table(paging.directory) };
        let mut index = start as usize >> 22;
        while index <= (end as usize - 1) >> 22 {
            if pd[index] & PRESENT == 0 {
                pd[index] = new_table(false) | PRESENT | WRITABLE | (flags & USER);
            }
            index += 1;
        }
    })
}

/// The PD a page belongs in: the current one (CR3) for the user half, the kernel PD for the
/// kernel half (whose PTs every PD shares).
fn directory_for(paging: &Paging, page: u32) -> u32 {
    if page < KERNEL_BASE { cr3() & !FLAGS } else { paging.directory }
}

/// Map the page at `virtual_address` to `frame` with `flags` (PRESENT is added). User half: in the
/// current PD, adding a user PT (U/S and R/W in its PDE; the PTE decides) if needed. Kernel half:
/// only where a PT exists ([`reserve_tables`]), else [`MapError::NoTable`].
pub fn map(virtual_address: u32, frame: Frame, flags: u32) -> Result<(), MapError> {
    with(|paging| {
        let page = virtual_address & !FLAGS;
        check_outside_direct_map(paging, page)?;
        // SAFETY: the PDs and their tables are in the direct map.
        let pd = unsafe { table(directory_for(paging, page)) };
        let pde = &mut pd[page as usize >> 22];
        if *pde & PRESENT == 0 {
            if page >= KERNEL_BASE {
                return Err(MapError::NoTable);
            }
            *pde = try_new_table(false).ok_or(MapError::OutOfMemory)? | PRESENT | WRITABLE | USER;
        }
        let pt = unsafe { table(*pde & !FLAGS) };
        let pte = &mut pt[(page as usize >> 12) & (ENTRIES - 1)];
        if *pte & PRESENT != 0 {
            return Err(MapError::AlreadyMapped);
        }
        *pte = frame.address() | (flags & FLAGS) | PRESENT;
        Ok(())
    })
}

/// Remove the mapping of the page at `virtual_address`; returns the frame it mapped (not freed).
pub fn unmap(virtual_address: u32) -> Result<Frame, MapError> {
    with(|paging| unmap_locked(paging, virtual_address))
}

fn unmap_locked(paging: &Paging, virtual_address: u32) -> Result<Frame, MapError> {
    let page = virtual_address & !FLAGS;
    check_outside_direct_map(paging, page)?;
    // SAFETY: as in `map`.
    let pde = unsafe { table(directory_for(paging, page)) }[page as usize >> 22];
    if pde & PRESENT == 0 {
        return Err(MapError::NotMapped);
    }
    let pte = &mut unsafe { table(pde & !FLAGS) }[(page as usize >> 12) & (ENTRIES - 1)];
    if *pte & PRESENT == 0 {
        return Err(MapError::NotMapped);
    }
    let frame = Frame::containing(*pte & !FLAGS);
    *pte = 0;
    // SAFETY: `invlpg` drops the one stale TLB entry; it touches no memory.
    unsafe { asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags)) };
    Ok(frame)
}

/// Physical end of the direct map.
#[cfg_attr(not(test), allow(dead_code))]
pub fn direct_end() -> u32 {
    with(|paging| paging.direct_end)
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::Ordering;

    use super::*;
    use crate::interrupts::expected::{expect, CAUGHT, CR2, ERROR_CODE};

    /// Read a u32 at `address`; 2 bytes (`mov eax, [eax]` = 8B 00), so the test hook can skip it.
    fn read(address: u32) -> u32 {
        let value: u32;
        // SAFETY: a fault is caught by the test hook (`expect`) and skipped.
        unsafe { asm!("mov eax, [eax]", inout("eax") address => value, options(nostack, readonly)) };
        value
    }

    /// Write a u32 at `address`; 2 bytes (`mov [eax], edx` = 89 10).
    fn write(address: u32, value: u32) {
        // SAFETY: as in `read`.
        unsafe { asm!("mov [eax], edx", in("eax") address, in("edx") value, options(nostack)) };
    }

    /// Run `access`, which must fault once with a page fault; returns (error code, CR2).
    fn page_fault(access: impl Fn()) -> (u32, u32) {
        let before = CAUGHT.load(Ordering::Relaxed);
        expect(14, 2);
        access();
        assert_eq!(CAUGHT.load(Ordering::Relaxed) - before, 1, "no page fault");
        (ERROR_CODE.load(Ordering::Relaxed), CR2.load(Ordering::Relaxed))
    }

    #[test_case]
    fn paging_is_on_with_write_protection() {
        let cr0: u32;
        // SAFETY: reading CR0 has no side effect.
        unsafe { asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags)) };
        assert_eq!(cr0 & (1 << 31 | 1 << 16), 1 << 31 | 1 << 16, "CR0 {cr0:#x}");
        assert_eq!(cr3(), PAGING.lock().as_ref().unwrap().directory);
    }

    #[test_case]
    fn the_kernel_runs_in_the_higher_half() {
        let kmain = crate::kmain as *const () as u32;
        assert!(kmain >= 0xC010_0000, "kmain at {kmain:#x}");
        assert_eq!(translate(kmain).map(|(physical, _)| physical), Some(virt_to_phys(kmain)));
    }

    #[test_case]
    fn the_low_mapping_is_gone() {
        assert_eq!(translate(0x10_0000), None);
        // Error code 0: a read (bit 1 clear) of a page not present (bit 0 clear), in ring 0.
        assert_eq!(page_fault(|| { read(0x10_0000); }), (0, 0x10_0000));
    }

    #[test_case]
    fn code_and_constants_are_read_only() {
        static CONSTANT: u32 = 7;
        let address = &raw const CONSTANT as u32;
        let (_, flags) = translate(address).unwrap();
        assert_eq!(flags & WRITABLE, 0);
        // Error code 3: a write (bit 1) to a present page (bit 0, a protection fault).
        assert_eq!(page_fault(|| write(address, 8)), (3, address));
        assert_eq!(unsafe { core::ptr::read_volatile(&raw const CONSTANT) }, 7);
        let (_, text_flags) = translate(crate::kmain as *const () as u32).unwrap();
        assert_eq!(text_flags & WRITABLE, 0);
    }

    #[test_case]
    fn data_and_the_cpu_tables_are_writable() {
        static VARIABLE: SpinLock<u32> = SpinLock::new(0);
        let (_, flags) = translate(&raw const VARIABLE as u32).unwrap();
        assert_ne!(flags & WRITABLE, 0);
        // The CPU sets the TSS busy bit in the GDT: its page must be writable.
        let (_, gdt_flags) = translate(crate::gdt::table_address()).unwrap();
        assert_ne!(gdt_flags & WRITABLE, 0);
    }

    #[test_case]
    fn the_direct_map_covers_ram_and_vga() {
        assert_eq!(translate(0xC00B_8000), Some((0xB_8000, PRESENT | WRITABLE)));
        let end = direct_end();
        assert!(end >= 16 << 20, "direct map ends at {end:#x}");
        for physical in [0x10_0000 - PAGE_SIZE, end - PAGE_SIZE] {
            assert_eq!(translate(phys_to_virt(physical)).map(|(p, _)| p), Some(physical));
        }
        assert_eq!(translate(phys_to_virt(end)), None);
    }

    #[test_case]
    fn the_guard_page_is_not_mapped() {
        let guard = guard_page();
        assert_eq!(translate(guard), None);
        assert!(translate(guard + PAGE_SIZE).is_some(), "the boot stack above it");
    }

    /// Above the heap window (0xF0000000-0xF0FFFFFF) and the task stacks; `init` reserves its PT
    /// in a test build.
    pub const PLACE: u32 = 0xFF00_0000;

    #[test_case]
    fn a_mapped_page_works_until_unmapped() {
        let frame = frames::alloc().unwrap();
        map(PLACE, frame, WRITABLE).unwrap();
        assert_eq!(map(PLACE, frame, WRITABLE), Err(MapError::AlreadyMapped));
        write(PLACE + 8, 0x1234_5678);
        // SAFETY: the same frame through the direct map.
        let seen = unsafe { core::ptr::read_volatile((phys_to_virt(frame.address()) + 8) as usize as *const u32) };
        assert_eq!(seen, 0x1234_5678);
        assert_eq!(unmap(PLACE), Ok(frame));
        assert_eq!(unmap(PLACE), Err(MapError::NotMapped));
        // `invlpg` dropped the cached translation: the next read faults.
        assert_eq!(page_fault(|| { read(PLACE + 8); }), (0, PLACE + 8));
        assert_eq!(map(0xC010_0000, frame, 0), Err(MapError::DirectMap));
        frames::free(frame);
    }

    #[test_case]
    fn map_refuses_a_new_kernel_table() {
        let frame = frames::alloc().unwrap();
        assert_eq!(map(PLACE + (4 << 20), frame, WRITABLE), Err(MapError::NoTable));
        frames::free(frame);
    }

    #[test_case]
    fn a_user_table_without_frames_is_an_error() {
        // Every free frame taken, one kept to map: the page needs a new user PT, and there is no
        // frame for it. In the kernel PD's user half, which nothing else uses.
        let page = 0x1000_0000;
        let mut taken = alloc::vec::Vec::with_capacity(frames::counts().0 + 16);
        let frame = frames::alloc().unwrap();
        without_interrupts(|| {
            while let Some(other) = frames::alloc() {
                taken.push(other);
            }
            assert_eq!(map(page, frame, USER | WRITABLE), Err(MapError::OutOfMemory));
            for other in taken.drain(..) {
                frames::free(other);
            }
        });
        assert_eq!(translate(page), None, "nothing left behind");
        frames::free(frame);
    }

    #[test_case]
    fn a_process_directory_shares_the_kernel_half() {
        let before = frames::counts().0;
        let directory = new_directory().unwrap();
        // SAFETY: both PDs are in the direct map; only read.
        let (new, kernel) = unsafe { (table(directory), table(kernel_directory())) };
        let first_kernel = KERNEL_BASE as usize >> 22;
        assert!(new[..first_kernel].iter().all(|&pde| pde == 0), "user half empty");
        assert_eq!(new[first_kernel..], kernel[first_kernel..], "kernel half the same");
        free_directory(directory);
        assert_eq!(frames::counts().0, before);
    }

    #[test_case]
    fn both_tss_load_the_kernel_directory() {
        // SAFETY: only read; no task switch is running.
        let (main, double_fault) = unsafe { ((*crate::tss::MAIN.get()).cr3, (*crate::tss::DOUBLE_FAULT.get()).cr3) };
        assert_eq!((main, double_fault), (cr3(), cr3()));
    }
}
