//! A minimal ELF loader's first half (step 12): check an ELF32 executable and list what to load.
//!
//! Only what the user programs need: a static `ET_EXEC` for i386, little-endian, whose `PT_LOAD`
//! segments all lie in the user program window. Mapping the pages is `user`'s job; this file
//! touches no memory but the bytes it is given. Since step 13f a program is on the disk, so
//! [`parse_headers`] gets only its first page (the ELF and program headers) and its size. See
//! `docs/kernel/elf.md`.

use core::fmt;

/// The user program window: one page table in each process PD (step 13).
pub const PROGRAM_START: u32 = 0x0040_0000;
pub const PROGRAM_END: u32 = 0x0080_0000;
/// Most `PT_LOAD` segments kept; the linker script makes four at most.
pub const MAX_SEGMENTS: usize = 8;
/// The headers must lie in this much of the file: the first page, which the loader reads.
pub const FIRST_PAGE: usize = 4096;

const HEADER_SIZE: usize = 52;
const PROGRAM_HEADER_SIZE: usize = 32;
const ET_EXEC: u16 = 2;
const EM_386: u16 = 3;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

/// One `PT_LOAD` segment: `file_size` bytes from `offset` in the file go to `address`, the rest
/// of `memory_size` is zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub address: u32,
    pub memory_size: u32,
    pub offset: u32,
    pub file_size: u32,
    pub writable: bool,
    pub executable: bool,
}

impl Segment {
    const EMPTY: Segment = Segment { address: 0, memory_size: 0, offset: 0, file_size: 0, writable: false, executable: false };

    pub fn end(&self) -> u32 {
        self.address + self.memory_size
    }
}

/// A checked program: where to start, and what to load.
#[derive(Debug)]
pub struct Image {
    pub entry: u32,
    segments: [Segment; MAX_SEGMENTS],
    count: usize,
}

impl Image {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    TooShort,
    BadMagic,
    Not32Bit,
    NotLittleEndian,
    BadVersion,
    NotExecutable,
    WrongMachine,
    HeadersOutsideFile,
    TooManySegments,
    SegmentOutsideFile,
    FileLargerThanMemory,
    SegmentOutsideWindow,
    NoSegments,
    EntryNotExecutable,
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            ElfError::TooShort => "shorter than an ELF header",
            ElfError::BadMagic => "no ELF magic",
            ElfError::Not32Bit => "not 32-bit",
            ElfError::NotLittleEndian => "not little-endian",
            ElfError::BadVersion => "not ELF version 1",
            ElfError::NotExecutable => "not an executable (ET_EXEC)",
            ElfError::WrongMachine => "not for i386",
            ElfError::HeadersOutsideFile => "program headers outside the file's first page",
            ElfError::TooManySegments => "too many PT_LOAD segments",
            ElfError::SegmentOutsideFile => "a segment's bytes lie outside the file",
            ElfError::FileLargerThanMemory => "a segment's file size is larger than its memory size",
            ElfError::SegmentOutsideWindow => "a segment lies outside 0x00400000-0x00800000",
            ElfError::NoSegments => "no PT_LOAD segment",
            ElfError::EntryNotExecutable => "the entry is not in an executable segment",
        })
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// Check a user program from its first bytes (`bytes`: at most [`FIRST_PAGE`], fewer for a short
/// file) and its `file_size`, and list its `PT_LOAD` segments. The ELF and program headers must
/// lie in `bytes`; every segment's file part inside `file_size`. Other segment types (the stack
/// note, `PT_PHDR`) are ignored.
pub fn parse_headers(bytes: &[u8], file_size: usize) -> Result<Image, ElfError> {
    debug_assert!(bytes.len() <= file_size);
    if bytes.len() < HEADER_SIZE {
        return Err(ElfError::TooShort);
    }
    if bytes[..4] != *b"\x7fELF" {
        return Err(ElfError::BadMagic);
    }
    if bytes[4] != 1 {
        return Err(ElfError::Not32Bit);
    }
    if bytes[5] != 1 {
        return Err(ElfError::NotLittleEndian);
    }
    if bytes[6] != 1 || u32_at(bytes, 20) != 1 {
        return Err(ElfError::BadVersion);
    }
    if u16_at(bytes, 16) != ET_EXEC {
        return Err(ElfError::NotExecutable);
    }
    if u16_at(bytes, 18) != EM_386 {
        return Err(ElfError::WrongMachine);
    }
    let entry = u32_at(bytes, 24);
    let table = u32_at(bytes, 28) as usize;
    let entry_size = u16_at(bytes, 42) as usize;
    let count = u16_at(bytes, 44) as usize;
    let table_end = entry_size.checked_mul(count).and_then(|size| size.checked_add(table));
    if entry_size < PROGRAM_HEADER_SIZE || table_end.is_none_or(|end| end > bytes.len()) {
        return Err(ElfError::HeadersOutsideFile);
    }

    let mut image = Image { entry, segments: [Segment::EMPTY; MAX_SEGMENTS], count: 0 };
    for index in 0..count {
        let header = table + index * entry_size;
        if u32_at(bytes, header) != PT_LOAD {
            continue;
        }
        let flags = u32_at(bytes, header + 24);
        let segment = Segment {
            offset: u32_at(bytes, header + 4),
            address: u32_at(bytes, header + 8),
            file_size: u32_at(bytes, header + 16),
            memory_size: u32_at(bytes, header + 20),
            writable: flags & PF_W != 0,
            executable: flags & PF_X != 0,
        };
        if segment.offset.checked_add(segment.file_size).is_none_or(|end| end as usize > file_size) {
            return Err(ElfError::SegmentOutsideFile);
        }
        if segment.file_size > segment.memory_size {
            return Err(ElfError::FileLargerThanMemory);
        }
        if segment.address < PROGRAM_START
            || segment.address.checked_add(segment.memory_size).is_none_or(|end| end > PROGRAM_END) {
            return Err(ElfError::SegmentOutsideWindow);
        }
        if image.count == MAX_SEGMENTS {
            return Err(ElfError::TooManySegments);
        }
        image.segments[image.count] = segment;
        image.count += 1;
    }
    if image.count == 0 {
        return Err(ElfError::NoSegments);
    }
    if !image.segments().iter().any(|s| s.executable && s.address <= entry && entry < s.end()) {
        return Err(ElfError::EntryNotExecutable);
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid file: header, one program header, then 16 bytes of code loaded at 0x00400000.
    fn good() -> [u8; 100] {
        let mut file = [0u8; 100];
        file[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
        put16(&mut file, 16, ET_EXEC);
        put16(&mut file, 18, EM_386);
        put32(&mut file, 20, 1);
        put32(&mut file, 24, PROGRAM_START + 4); // entry
        put32(&mut file, 28, 52); // program header table
        put16(&mut file, 42, PROGRAM_HEADER_SIZE as u16);
        put16(&mut file, 44, 1);
        put32(&mut file, 52, PT_LOAD);
        put32(&mut file, 56, 84); // offset
        put32(&mut file, 60, PROGRAM_START);
        put32(&mut file, 68, 16); // file size
        put32(&mut file, 72, 32); // memory size
        put32(&mut file, 76, PF_X | 4);
        file
    }

    fn put16(file: &mut [u8], offset: usize, value: u16) {
        file[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(file: &mut [u8], offset: usize, value: u32) {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn with(change: impl FnOnce(&mut [u8; 100])) -> Result<Image, ElfError> {
        let mut file = good();
        change(&mut file);
        parse_headers(&file, file.len())
    }

    #[test_case]
    fn the_elf_loader_reads_a_good_file() {
        let image = parse_headers(&good(), 100).unwrap();
        assert_eq!(image.entry, PROGRAM_START + 4);
        assert_eq!(image.segments(), &[Segment { address: PROGRAM_START, memory_size: 32, offset: 84,
                                                 file_size: 16, writable: false, executable: true }]);
    }

    #[test_case]
    fn the_elf_loader_refuses_bad_files() {
        assert_eq!(parse_headers(&good()[..40], 40).unwrap_err(), ElfError::TooShort);
        assert_eq!(with(|f| f[1] = b'X').unwrap_err(), ElfError::BadMagic);
        assert_eq!(with(|f| f[4] = 2).unwrap_err(), ElfError::Not32Bit);
        assert_eq!(with(|f| f[5] = 2).unwrap_err(), ElfError::NotLittleEndian);
        assert_eq!(with(|f| put32(f, 20, 2)).unwrap_err(), ElfError::BadVersion);
        assert_eq!(with(|f| put16(f, 16, 3)).unwrap_err(), ElfError::NotExecutable);
        assert_eq!(with(|f| put16(f, 18, 62)).unwrap_err(), ElfError::WrongMachine);
        assert_eq!(with(|f| put16(f, 44, 2)).unwrap_err(), ElfError::HeadersOutsideFile);
        assert_eq!(with(|f| put32(f, 68, 17)).unwrap_err(), ElfError::SegmentOutsideFile);
        assert_eq!(with(|f| put32(f, 72, 8)).unwrap_err(), ElfError::FileLargerThanMemory);
        assert_eq!(with(|f| put32(f, 60, PROGRAM_START - 0x1000)).unwrap_err(), ElfError::SegmentOutsideWindow);
        assert_eq!(with(|f| put32(f, 60, PROGRAM_END - 16)).unwrap_err(), ElfError::SegmentOutsideWindow);
        assert_eq!(with(|f| put32(f, 52, 6)).unwrap_err(), ElfError::NoSegments);
        assert_eq!(with(|f| put32(f, 24, PROGRAM_START + 32)).unwrap_err(), ElfError::EntryNotExecutable);
        assert_eq!(with(|f| put32(f, 76, 4)).unwrap_err(), ElfError::EntryNotExecutable);
    }
    #[test_case]
    fn elf_headers_must_be_in_the_first_page() {
        let file = good();
        // Only the headers given (84 bytes), the segment's bytes beyond them but inside the file.
        assert!(parse_headers(&file[..84], 100).is_ok());
        assert_eq!(parse_headers(&file[..84], 99).unwrap_err(), ElfError::SegmentOutsideFile, "past the file's end");
        assert_eq!(parse_headers(&file[..80], 100).unwrap_err(), ElfError::HeadersOutsideFile, "headers cut off");
    }
}
