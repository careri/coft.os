//! The Multiboot 1 information structure (MBI): the memory map and what the loader put in memory.
//!
//! `_start` hands its physical address (EBX) to `kmain`. It is read through the boot mapping
//! (physical 0-4 MiB at 0xC0000000, `boot.rs`) before `paging::init`, so every part read must lie
//! below 4 MiB: anything above panics. QEMU puts it all below 1.5 MiB; GRUB with an unstripped
//! kernel may put the ELF section headers higher (a known limit). The struct has no length field: only the fields whose bit in
//! `flags` is set exist, so only those are read (spec section 3.3).
//!
//! [`Info::parse`] copies what later steps need (the memory regions, the modules) and the ranges
//! that must never be handed out as free frames: the MBI itself, the memory map, the strings, the
//! ELF section headers with their loaded sections, and the modules. Flag bits 4 (a.out symbols), 7
//! (drives), 8 (config table), 10 (APM) and 11 (VBE) are not read and not reserved.

/// Flag bits of the MBI's first field.
const MEMORY: u32 = 1 << 0;
const COMMAND_LINE: u32 = 1 << 2;
const MODULES: u32 = 1 << 3;
const ELF_SECTIONS: u32 = 1 << 5;
const MEMORY_MAP: u32 = 1 << 6;
const LOADER_NAME: u32 = 1 << 9;

/// Byte offsets of the fields read.
const FLAGS_AT: u32 = 0;
const MEM_UPPER_AT: u32 = 8;
const CMDLINE_AT: u32 = 16;
const MODS_COUNT_AT: u32 = 20;
const MODS_ADDR_AT: u32 = 24;
const ELF_NUM_AT: u32 = 28;
const ELF_SIZE_AT: u32 = 32;
const ELF_ADDR_AT: u32 = 36;
const MMAP_LENGTH_AT: u32 = 44;
const MMAP_ADDR_AT: u32 = 48;
const LOADER_NAME_AT: u32 = 64;
/// The MBI up to and including the VBE fields: reserved as a whole, without reading it.
pub const INFO_SIZE: u32 = 88;

/// A module entry: start, end, string, reserved.
const MODULE_SIZE: u32 = 16;
/// A memory map entry without its `size` field: base (u64), length (u64), type (u32).
const MIN_ENTRY_SIZE: u32 = 20;
/// In an ELF32 section header: `sh_addr` and `sh_size`.
const SECTION_ADDR_AT: u32 = 12;
const SECTION_SIZE_AT: u32 = 20;
/// The longest string looked at; a longer one is reserved up to here.
const MAX_STRING: u32 = 4096;

pub const MAX_REGIONS: usize = 32;
pub const MAX_RESERVED: usize = 48;
pub const MAX_MODULES: usize = 8;

/// Physical memory from `start` up to (not including) `end`. 64-bit, so the 4 GiB end fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    pub const EMPTY: Range = Range { start: 0, end: 0 };

    /// From a base and a length, the end saturating instead of wrapping.
    pub const fn sized(start: u64, length: u64) -> Range {
        Range { start, end: start.saturating_add(length) }
    }

    #[allow(dead_code, reason = "used by the frame tests; step 9 uses it")]
    pub const fn overlaps(&self, other: &Range) -> bool {
        self.start < other.end && other.start < self.end
    }

    #[allow(dead_code, reason = "used by the frame tests")]
    pub const fn contains(&self, other: &Range) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

/// The longest module name kept: the last part of its path, up to the first space.
pub const MAX_NAME: usize = 32;

/// A module the loader put in memory (steps 12-13: the user programs, from `run.py`'s `-initrd`; since step 13f none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Module {
    pub range: Range,
    name: [u8; MAX_NAME],
    name_length: usize,
}

impl Module {
    pub const EMPTY: Module = Module { range: Range::EMPTY, name: [0; MAX_NAME], name_length: 0 };

    /// The file name: QEMU gives the path as typed (`target/…/hello`), this keeps `hello`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_length]).unwrap_or("?")
    }
}

/// One memory map entry. Type 1 is available RAM; 2 reserved, 3 ACPI reclaimable, 4 ACPI NVS,
/// 5 bad memory. Anything but 1 is never handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub range: Range,
    pub kind: u32,
}

impl Region {
    pub const AVAILABLE: u32 = 1;
    const EMPTY: Region = Region { range: Range::EMPTY, kind: 0 };

    pub const fn is_available(&self) -> bool {
        self.kind == Self::AVAILABLE
    }

    pub const fn kind_name(&self) -> &'static str {
        match self.kind {
            1 => "available",
            3 => "ACPI reclaimable",
            4 => "ACPI NVS",
            5 => "bad",
            _ => "reserved",
        }
    }
}

/// What the kernel keeps from the MBI, so nothing reads the MBI after boot (from step 9 it may not
/// be mapped).
pub struct Info {
    pub address: u32,
    pub flags: u32,
    regions: [Region; MAX_REGIONS],
    region_count: usize,
    /// Memory map entries past [`MAX_REGIONS`]: not copied, but [`memory_map`] still gives them.
    pub dropped_regions: usize,
    reserved: [Range; MAX_RESERVED],
    reserved_count: usize,
    modules: [Module; MAX_MODULES],
    module_count: usize,
}

impl Info {
    /// Read the MBI at `address`.
    ///
    /// # Safety
    /// `address` must point to a valid MBI, with every address in it readable (paging off).
    pub unsafe fn parse(address: u32) -> Info {
        let mut info = Info {
            address,
            flags: unsafe { read32(address + FLAGS_AT) },
            regions: [Region::EMPTY; MAX_REGIONS],
            region_count: 0,
            dropped_regions: 0,
            reserved: [Range::EMPTY; MAX_RESERVED],
            reserved_count: 0,
            modules: [Module::EMPTY; MAX_MODULES],
            module_count: 0,
        };
        for region in unsafe { memory_map(address) } {
            if info.region_count < MAX_REGIONS {
                info.regions[info.region_count] = region;
                info.region_count += 1;
            } else {
                info.dropped_regions += 1;
            }
        }
        unsafe { info.find_reserved() };
        info
    }

    unsafe fn find_reserved(&mut self) {
        let address = self.address;
        self.reserve(Range::sized(address as u64, INFO_SIZE as u64));
        if self.flags & MEMORY_MAP != 0 {
            let (start, length) = unsafe { (read32(address + MMAP_ADDR_AT), read32(address + MMAP_LENGTH_AT)) };
            self.reserve(Range::sized(start as u64, length as u64));
        }
        if self.flags & COMMAND_LINE != 0 {
            self.reserve(unsafe { string(read32(address + CMDLINE_AT)) });
        }
        if self.flags & LOADER_NAME != 0 {
            self.reserve(unsafe { string(read32(address + LOADER_NAME_AT)) });
        }
        if self.flags & MODULES != 0 {
            let (count, table) = unsafe { (read32(address + MODS_COUNT_AT), read32(address + MODS_ADDR_AT)) };
            self.reserve(Range::sized(table as u64, count as u64 * MODULE_SIZE as u64));
            for entry in (0..count).map(|index| table + index * MODULE_SIZE) {
                let (start, end, name) = unsafe { (read32(entry), read32(entry + 4), read32(entry + 8)) };
                let module = Range { start: start as u64, end: end as u64 };
                self.reserve(module);
                self.reserve(unsafe { string(name) });
                if self.module_count < MAX_MODULES {
                    self.modules[self.module_count] = unsafe { module_with_name(module, name) };
                    self.module_count += 1;
                }
            }
        }
        if self.flags & ELF_SECTIONS != 0 {
            let (count, size, table) =
                unsafe { (read32(address + ELF_NUM_AT), read32(address + ELF_SIZE_AT), read32(address + ELF_ADDR_AT)) };
            self.reserve(Range::sized(table as u64, count as u64 * size as u64));
            for header in (0..count).map(|index| table + index * size) {
                let (start, length) = unsafe { (read32(header + SECTION_ADDR_AT), read32(header + SECTION_SIZE_AT)) };
                // Address 0: not loaded (debug info, the null section).
                if start != 0 && length != 0 {
                    self.reserve(Range::sized(start as u64, length as u64));
                }
            }
        }
    }

    fn reserve(&mut self, range: Range) {
        if range.start == range.end {
            return;
        }
        // Too many to keep means a frame that must not be handed out could be: stop here.
        assert!(self.reserved_count < MAX_RESERVED, "Multiboot: more than {MAX_RESERVED} reserved ranges");
        self.reserved[self.reserved_count] = range;
        self.reserved_count += 1;
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions[..self.region_count]
    }

    /// The MBI's own ranges: the struct, the memory map, strings, ELF sections, modules.
    pub fn reserved(&self) -> &[Range] {
        &self.reserved[..self.reserved_count]
    }

    /// The modules the loader put in memory (step 12: the user programs).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn modules(&self) -> &[Module] {
        &self.modules[..self.module_count]
    }
}

/// The memory map of the MBI at `address`, read as it is iterated: the entries if flag bit 6 is
/// set, else one available region of `mem_upper` KiB from 1 MiB (flag bit 0), else nothing.
///
/// # Safety
/// As for [`Info::parse`]; the MBI must still be there while the iterator is used.
pub unsafe fn memory_map(address: u32) -> MemoryMap {
    let flags = unsafe { read32(address + FLAGS_AT) };
    if flags & MEMORY_MAP != 0 {
        let (start, length) = unsafe { (read32(address + MMAP_ADDR_AT), read32(address + MMAP_LENGTH_AT)) };
        MemoryMap::Entries { next: start, end: start.saturating_add(length) }
    } else if flags & MEMORY != 0 {
        let upper = unsafe { read32(address + MEM_UPPER_AT) } as u64 * 1024;
        MemoryMap::Upper(Some(Region { range: Range::sized(0x10_0000, upper), kind: Region::AVAILABLE }))
    } else {
        MemoryMap::Upper(None)
    }
}

#[derive(Clone)]
pub enum MemoryMap {
    /// Walking the entries: `next` is the `size` field of the next one.
    Entries { next: u32, end: u32 },
    /// The `mem_upper` fallback.
    Upper(Option<Region>),
}

impl Iterator for MemoryMap {
    type Item = Region;

    fn next(&mut self) -> Option<Region> {
        match self {
            MemoryMap::Upper(region) => region.take(),
            MemoryMap::Entries { next, end } => loop {
                // `size` does not count itself. Too small, or past the map's end: stop.
                if next.saturating_add(4 + MIN_ENTRY_SIZE) > *end {
                    return None;
                }
                let at = *next;
                let size = unsafe { read32(at) };
                if size < MIN_ENTRY_SIZE || at.saturating_add(4).saturating_add(size) > *end {
                    *next = *end;
                    return None;
                }
                *next = at + 4 + size;
                // SAFETY: inside the map the MBI points to (checked against `end` above).
                let (base, length, kind) = unsafe { (read64(at + 4), read64(at + 12), read32(at + 20)) };
                // Some BIOSes give entries of length 0: skipped (`mem` would print end - 1).
                if length != 0 {
                    return Some(Region { range: Range::sized(base, length), kind });
                }
            },
        }
    }
}

/// The module at `range` named by the last path part of the string at `string`, up to its first
/// space (QEMU puts the whole `-initrd` entry there, arguments included).
unsafe fn module_with_name(range: Range, string: u32) -> Module {
    let mut module = Module { range, ..Module::EMPTY };
    let mut offset = 0;
    loop {
        let byte = if offset < MAX_STRING { unsafe { read8(string + offset) } } else { 0 };
        match byte {
            0 | b' ' => break,
            b'/' => module.name_length = 0, // a directory: start again
            _ if module.name_length < MAX_NAME => {
                module.name[module.name_length] = byte;
                module.name_length += 1;
            }
            _ => {} // longer than MAX_NAME: cut
        }
        offset += 1;
    }
    module
}

/// A NUL-terminated string at `address`, its NUL included (at most [`MAX_STRING`] bytes).
unsafe fn string(address: u32) -> Range {
    let mut length = 0;
    while length < MAX_STRING && unsafe { read8(address + length) } != 0 {
        length += 1;
    }
    Range::sized(address as u64, length as u64 + 1)
}

/// The boot mapping covers physical 0-4 MiB; the MBI is read before `paging::init`.
const READABLE_END: u32 = 4 << 20;

/// The virtual address of `size` bytes of MBI data at physical `address`.
fn mapped(address: u32, size: u32) -> usize {
    assert!(address.checked_add(size).is_some_and(|end| end <= READABLE_END),
            "Multiboot data above 4 MiB at {address:#x}: not in the boot mapping");
    crate::paging::phys_to_virt(address) as usize
}

// The MBI's fields are only 4-byte aligned, the memory map's 64-bit fields not even that.
unsafe fn read8(address: u32) -> u8 {
    unsafe { core::ptr::read_volatile(mapped(address, 1) as *const u8) }
}

unsafe fn read32(address: u32) -> u32 {
    unsafe { core::ptr::read_unaligned(mapped(address, 4) as *const u32) }
}

unsafe fn read64(address: u32) -> u64 {
    unsafe { core::ptr::read_unaligned(mapped(address, 8) as *const u64) }
}

#[cfg(test)]
pub mod fake {
    //! A fake MBI in a buffer on the boot stack. The parser takes physical addresses, so `base()`
    //! and every address written into the fake are physical (`virt_to_phys`); the buffer lies in
    //! the kernel image, below 4 MiB, so the parser's 4 MiB check passes.

    pub struct Fake {
        words: [u32; 256],
    }

    impl Fake {
        pub const fn new() -> Self {
            Self { words: [0; 256] }
        }

        /// The buffer's physical address.
        pub fn base(&self) -> u32 {
            crate::paging::virt_to_phys(self.words.as_ptr() as u32)
        }

        fn bytes(&mut self) -> &mut [u8] {
            // SAFETY: the same memory as `words`, as bytes.
            unsafe { core::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast(), 1024) }
        }

        pub fn put32(&mut self, offset: usize, value: u32) {
            self.bytes()[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        pub fn put64(&mut self, offset: usize, value: u64) {
            self.bytes()[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }

        /// A NUL-terminated string; returns its address.
        pub fn put_str(&mut self, offset: usize, text: &str) -> u32 {
            self.bytes()[offset..offset + text.len()].copy_from_slice(text.as_bytes());
            self.bytes()[offset + text.len()] = 0;
            self.base() + offset as u32
        }

        /// A memory map entry with the given `size` field; returns the offset after it.
        pub fn put_entry(&mut self, offset: usize, size: u32, base: u64, length: u64, kind: u32) -> usize {
            self.put32(offset, size);
            self.put64(offset + 4, base);
            self.put64(offset + 12, length);
            self.put32(offset + 20, kind);
            offset + 4 + size as usize
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    const MMAP: usize = 0x100;
    const ELF: usize = 0x200;
    const NAME: usize = 0x300;
    const MODS: usize = 0x380;

    /// Flags 0x26D: memory, command line, modules, ELF sections, memory map, loader name. Filled in
    /// place: the MBI holds its own addresses, so it must not move afterwards.
    fn fill_full(fake: &mut Fake) {
        let base = fake.base();
        fake.put32(0, MEMORY | COMMAND_LINE | MODULES | ELF_SECTIONS | MEMORY_MAP | LOADER_NAME);
        fake.put32(8, 0x7B80);
        // Memory map: an empty entry (skipped), sizes 20, 24 (4 bytes padding: the walk must use
        // `size`), 20, then 16: the walk stops there on `size` alone, since the map goes on for
        // 28 more bytes.
        let mut at = fake.put_entry(MMAP, 20, 0, 0, 1);
        at = fake.put_entry(at, 20, 0, 0x9_FC00, 1);
        at = fake.put_entry(at, 24, 0x10_0000, 0x1EE_0000, 1);
        at = fake.put_entry(at, 20, 0x9_FC00, 0x400, 2);
        fake.put32(at, 16);
        let length = at + 28 - MMAP;
        fake.put32(44, length as u32);
        fake.put32(48, base + MMAP as u32);
        // ELF section headers: the null section, one loaded at 3 MiB, one not loaded (address 0).
        fake.put32(28, 3);
        fake.put32(32, 40);
        fake.put32(36, base + ELF as u32);
        fake.put32(ELF + 40 + 12, 0x30_0000);
        fake.put32(ELF + 40 + 20, 0x1000);
        fake.put32(ELF + 80 + 20, 0x500);
        let name = fake.put_str(NAME, "qemu");
        fake.put32(64, name);
        // One module at 4 MiB with its string, and the command line.
        fake.put32(20, 1);
        fake.put32(24, base + MODS as u32);
        fake.put32(MODS, 0x40_0000);
        fake.put32(MODS + 4, 0x40_1234);
        let module_name = fake.put_str(MODS + 0x20, "out/ramdisk");
        fake.put32(MODS + 8, module_name);
        let command_line = fake.put_str(MODS + 0x40, "x");
        fake.put32(16, command_line);
    }

    fn range(start: u32, length: u32) -> Range {
        Range::sized(start as u64, length as u64)
    }

    #[test_case]
    fn the_memory_map_walks_by_the_size_field() {
        let mut fake = Fake::new();
        fill_full(&mut fake);
        let info = unsafe { Info::parse(fake.base()) };
        let available = |start: u64, length: u64| Region { range: Range::sized(start, length), kind: 1 };
        assert_eq!(info.regions(), &[
            available(0, 0x9_FC00),
            available(0x10_0000, 0x1EE_0000),
            Region { range: range(0x9_FC00, 0x400), kind: 2 },
        ]);
        assert_eq!(info.dropped_regions, 0);
        assert_eq!(info.regions()[2].kind_name(), "reserved");
    }

    #[test_case]
    fn every_part_of_the_mbi_is_reserved() {
        let mut fake = Fake::new();
        fill_full(&mut fake);
        let base = fake.base();
        let info = unsafe { Info::parse(base) };
        let expected = [
            range(base, INFO_SIZE),
            range(base + MMAP as u32, 24 + 24 + 28 + 24 + 28),
            range(base + MODS as u32 + 0x40, 2),  // command line "x"
            range(base + NAME as u32, 5),         // loader name "qemu"
            range(base + MODS as u32, 16),        // module table
            range(0x40_0000, 0x1234),             // the module
            range(base + MODS as u32 + 0x20, 12), // its string "out/ramdisk"
            range(base + ELF as u32, 3 * 40),     // section headers
            range(0x30_0000, 0x1000),             // the loaded section
        ];
        assert_eq!(info.reserved(), &expected);
        assert_eq!(info.modules().len(), 1);
        assert_eq!(info.modules()[0].range, range(0x40_0000, 0x1234));
        assert_eq!(info.modules()[0].name(), "ramdisk", "the last part of the path");
    }

    #[test_case]
    fn without_a_memory_map_mem_upper_is_used() {
        let mut fake = Fake::new();
        fake.put32(0, MEMORY);
        fake.put32(8, 0x7B80);
        let info = unsafe { Info::parse(fake.base()) };
        assert_eq!(info.regions(), &[Region { range: range(0x10_0000, 0x7B80 * 1024), kind: 1 }]);
        assert_eq!(info.reserved(), &[range(fake.base(), INFO_SIZE)]);
    }

    #[test_case]
    fn ranges_saturate_and_compare() {
        assert_eq!(Range::sized(u64::MAX - 1, 5).end, u64::MAX);
        assert!(range(0, 0x1000).overlaps(&range(0xFFF, 1)));
        assert!(!range(0, 0x1000).overlaps(&range(0x1000, 1)));
        assert!(range(0, 0x2000).contains(&range(0x1000, 0x1000)));
        assert!(!range(0, 0x2000).contains(&range(0x1800, 0x1000)));
    }
}
