//! The ramdisk (step 13): a read-only tar archive that `run.py` packs and QEMU loads as a
//! Multiboot module (`ramdisk.tar`). It holds the user programs and a few data files.
//!
//! The archive is ustar: per file a 512-byte header (name, size in octal, a checksum, the type),
//! then the data, padded to a multiple of 512 bytes; two zero blocks end it. [`init`] walks the
//! headers once and keeps a table of the regular files: name, and the bytes, read in place through
//! the direct map (the module's frames are reserved since step 8, so nothing overwrites them).
//! Names are flat (no directories) and at most [`NAME_MAX`] bytes. See `docs/kernel/ramdisk.md`.

use alloc::boxed::Box;
use core::fmt;

use crate::frames;
use crate::paging;
use crate::sync::{without_interrupts, SpinLock};

/// The module the ramdisk comes in.
pub const MODULE_NAME: &str = "ramdisk.tar";
/// Most files kept; more are skipped with a warning.
pub const MAX_FILES: usize = 32;
/// Longest name kept, in bytes.
pub const NAME_MAX: usize = 31;
const BLOCK: usize = 512;

/// A file in the ramdisk.
#[derive(Clone, Copy)]
pub struct File {
    name: [u8; NAME_MAX],
    name_length: u8,
    data: &'static [u8],
}

impl File {
    const EMPTY: File = File { name: [0; NAME_MAX], name_length: 0, data: &[] };

    pub fn name(&self) -> &str {
        // `parse` keeps only UTF-8 names.
        core::str::from_utf8(&self.name[..self.name_length as usize]).unwrap_or("?")
    }

    pub fn bytes(&self) -> &'static [u8] {
        self.data
    }
}

/// Why `parse` stopped early. The files before it are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TarError {
    /// A header without the `ustar` magic.
    BadMagic,
    /// A header whose checksum does not match.
    BadChecksum,
    /// A size or checksum field that is not octal.
    BadNumber,
    /// The archive ends inside a header or a file's data.
    Truncated,
}

impl fmt::Display for TarError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            TarError::BadMagic => "a header without the ustar magic",
            TarError::BadChecksum => "a header with a bad checksum",
            TarError::BadNumber => "a field that is not octal",
            TarError::Truncated => "the archive ends early",
        })
    }
}

/// What `parse` found.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    /// Files written to the table.
    pub count: usize,
    /// Entries left out: not a regular file, a name too long (or not UTF-8, or with a prefix),
    /// or past [`MAX_FILES`].
    pub skipped: usize,
    /// Why the walk stopped before the end blocks, if it did.
    pub error: Option<TarError>,
}

/// An octal field: optional leading spaces, digits, then NUL or space (or the field's end).
fn octal(field: &[u8]) -> Result<usize, TarError> {
    let mut value: usize = 0;
    let mut digits = 0;
    for &byte in field.iter().skip_while(|&&b| b == b' ') {
        match byte {
            b'0'..=b'7' => {
                value = value.checked_mul(8).and_then(|v| v.checked_add((byte - b'0') as usize)).ok_or(TarError::BadNumber)?;
                digits += 1;
            }
            0 | b' ' => break,
            _ => return Err(TarError::BadNumber),
        }
    }
    if digits == 0 {
        return Err(TarError::BadNumber);
    }
    Ok(value)
}

/// The text of a NUL-terminated field.
fn text(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

/// Walk the archive's headers and write its regular files to `files`.
pub fn parse(archive: &'static [u8], files: &mut [File; MAX_FILES]) -> Summary {
    let mut summary = Summary { count: 0, skipped: 0, error: None };
    let mut offset = 0;
    loop {
        let Some(header) = archive.get(offset..offset + BLOCK) else {
            summary.error = Some(TarError::Truncated);
            return summary;
        };
        if header.iter().all(|&b| b == 0) {
            return summary; // the end blocks
        }
        if &header[257..262] != b"ustar" {
            summary.error = Some(TarError::BadMagic);
            return summary;
        }
        // The checksum: the sum of the header's bytes, with its own field counted as spaces.
        let sum: usize = header.iter().enumerate()
            .map(|(i, &b)| if (148..156).contains(&i) { b' ' as usize } else { b as usize })
            .sum();
        match octal(&header[148..156]) {
            Ok(stored) if stored == sum => {}
            Ok(_) => {
                summary.error = Some(TarError::BadChecksum);
                return summary;
            }
            Err(error) => {
                summary.error = Some(error);
                return summary;
            }
        }
        let size = match octal(&header[124..136]) {
            Ok(size) => size,
            Err(error) => {
                summary.error = Some(error);
                return summary;
            }
        };
        let start = offset + BLOCK;
        let Some(data) = start.checked_add(size).and_then(|end| archive.get(start..end)) else {
            summary.error = Some(TarError::Truncated);
            return summary;
        };
        let name = text(&header[..100]);
        let regular = matches!(header[156], b'0' | 0);
        let prefix = text(&header[345..500]);
        let usable = regular && !name.is_empty() && name.len() <= NAME_MAX && prefix.is_empty()
                     && core::str::from_utf8(name).is_ok();
        if usable && summary.count < MAX_FILES {
            let file = &mut files[summary.count];
            file.name[..name.len()].copy_from_slice(name);
            file.name_length = name.len() as u8;
            file.data = data;
            summary.count += 1;
        } else {
            summary.skipped += 1;
        }
        offset = start + size.div_ceil(BLOCK) * BLOCK;
    }
}

/// The files, set once by [`init`]. Leaked, so names and bytes are `'static`.
static FILES: SpinLock<&'static [File]> = SpinLock::new(&[]);

/// Find the `ramdisk.tar` module and read its table. Once, after `heap::init`. Prints a warning
/// for skipped entries or a damaged archive; without the module the ramdisk is empty.
pub fn init() {
    let (modules, count) = frames::modules();
    let Some(module) = modules[..count].iter().find(|m| m.name() == MODULE_NAME) else { return };
    if module.range.end > paging::direct_end() as u64 {
        crate::println!("ramdisk: {MODULE_NAME} lies outside the direct map; not used");
        return;
    }
    let start = paging::phys_to_virt(module.range.start as u32);
    // SAFETY: the module is in RAM that `frames` never hands out, inside the direct map, and
    // nothing writes to it.
    let archive = unsafe { core::slice::from_raw_parts(start as usize as *const u8, (module.range.end - module.range.start) as usize) };
    let files: &'static mut [File; MAX_FILES] = Box::leak(Box::new([File::EMPTY; MAX_FILES]));
    let summary = parse(archive, files);
    if summary.skipped > 0 {
        crate::println!("ramdisk: {} entries skipped (not a file, name over {NAME_MAX} bytes, or over {MAX_FILES} files)", summary.skipped);
    }
    if let Some(error) = summary.error {
        crate::println!("ramdisk: stopped at {error}; {} files kept", summary.count);
    }
    *FILES.lock() = &files[..summary.count];
}

/// Every file, in archive order.
pub fn files() -> &'static [File] {
    without_interrupts(|| *FILES.lock())
}

/// The file called `name` (`open`, step 13d).
#[cfg_attr(not(test), allow(dead_code))]
pub fn find(name: &str) -> Option<&'static File> {
    files().iter().find(|file| file.name() == name)
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    /// A ustar header for `name` with `size` and type `kind`, checksum filled in.
    fn header(name: &[u8], size: usize, kind: u8) -> [u8; BLOCK] {
        let mut block = [0u8; BLOCK];
        block[..name.len()].copy_from_slice(name);
        block[100..108].copy_from_slice(b"0000644\0");
        let size_field = alloc::format!("{size:011o}\0");
        block[124..136].copy_from_slice(size_field.as_bytes());
        block[136..148].copy_from_slice(b"00000000000\0");
        block[156] = kind;
        block[257..263].copy_from_slice(b"ustar\0");
        block[263..265].copy_from_slice(b"00");
        block[148..156].copy_from_slice(b"        ");
        let sum: usize = block.iter().map(|&b| b as usize).sum();
        block[148..156].copy_from_slice(alloc::format!("{sum:06o}\0 ").as_bytes());
        block
    }

    /// An archive of `(name, data, kind)` entries and the two end blocks, leaked.
    fn archive(entries: &[(&[u8], &[u8], u8)]) -> &'static [u8] {
        let mut bytes = Vec::new();
        for (name, data, kind) in entries {
            bytes.extend_from_slice(&header(name, data.len(), *kind));
            bytes.extend_from_slice(data);
            bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        }
        bytes.resize(bytes.len() + 2 * BLOCK, 0);
        bytes.leak()
    }

    fn parsed(archive: &'static [u8]) -> (Summary, Vec<(&'static str, &'static [u8])>) {
        let files: &'static mut [File; MAX_FILES] = Box::leak(Box::new([File::EMPTY; MAX_FILES]));
        let summary = parse(archive, files);
        let files: &'static [File; MAX_FILES] = files;
        let list = files[..summary.count].iter().map(|f| (f.name(), f.bytes())).collect();
        (summary, list)
    }

    #[test_case]
    fn the_ramdisk_reads_a_tar() {
        let data = [7u8; 600]; // over one block
        let (summary, files) = parsed(archive(&[(b"a", b"hi", b'0'), (b"big", &data, 0), (b"empty", b"", b'0')]));
        assert_eq!(summary, Summary { count: 3, skipped: 0, error: None });
        assert_eq!(files, [("a", &b"hi"[..]), ("big", &data[..]), ("empty", &b""[..])]);
    }

    #[test_case]
    fn the_ramdisk_skips_what_it_cannot_keep() {
        let long = [b'x'; NAME_MAX + 1];
        let (summary, files) = parsed(archive(&[(b"dir/", b"", b'5'), (&long, b"no", b'0'), (b"ok", b"yes", b'0')]));
        assert_eq!(summary, Summary { count: 1, skipped: 2, error: None });
        assert_eq!(files, [("ok", &b"yes"[..])]);
    }

    #[test_case]
    fn the_ramdisk_stops_at_a_bad_header() {
        let good = archive(&[(b"a", b"1", b'0'), (b"b", b"2", b'0')]);
        let mut bad_sum = good.to_vec();
        bad_sum[BLOCK * 2] ^= 1; // the second header's name: the checksum no longer matches
        let (summary, files) = parsed(bad_sum.leak());
        assert_eq!(summary.error, Some(TarError::BadChecksum));
        assert_eq!(files, [("a", &b"1"[..])], "the files before it are kept");

        let mut bad_magic = good.to_vec();
        bad_magic[257] = b'x';
        assert_eq!(parsed(bad_magic.leak()).0, Summary { count: 0, skipped: 0, error: Some(TarError::BadMagic) });

        let truncated = &good[..BLOCK]; // the first header, without its data block
        assert_eq!(parsed(truncated).0.error, Some(TarError::Truncated));
        assert_eq!(parsed(&good[..BLOCK * 4]).0.error, Some(TarError::Truncated), "no end blocks");
    }

    #[test_case]
    fn octal_fields() {
        assert_eq!(octal(b"00000000017\0"), Ok(15));
        assert_eq!(octal(b"  17 \0"), Ok(15));
        assert_eq!(octal(b"0000008\0"), Err(TarError::BadNumber));
        assert_eq!(octal(b"\0\0\0"), Err(TarError::BadNumber));
    }

    #[test_case]
    fn the_ramdisk_holds_the_programs() {
        let names: Vec<&str> = files().iter().map(|f| f.name()).collect();
        assert_eq!(names, ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "hello.txt"]);
        let text = find("hello.txt").unwrap().bytes();
        assert!(text.starts_with(b"Hello from the ramdisk."));
        assert_eq!(&find("hello").unwrap().bytes()[..4], b"\x7fELF");
    }
}
