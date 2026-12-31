//! The tar file system (steps 13, 13f): read-only files from a ustar archive on the disk.
//!
//! `run.py` packs the user programs and a few data files into a tar archive and QEMU attaches it
//! as the primary ATA disk (`ata.rs`). The archive is ustar: per file a 512-byte header (name,
//! size in octal, a checksum, the type), then the data, padded to a multiple of 512 bytes; two
//! zero blocks end it. A header is exactly one sector. [`init`] walks the headers once and keeps a
//! table of the regular files: name, first data sector, size. The data stays on the disk:
//! [`File::read_at`] reads it when asked. Names are flat (no directories) and at most
//! [`NAME_MAX`] bytes. Until step 13f the archive was a Multiboot module in RAM (the ramdisk).
//! See `docs/kernel/tarfs.md`.

use alloc::boxed::Box;
use core::fmt;

use crate::ata::{self, DiskError, SECTOR_SIZE};
use crate::sync::{without_interrupts, SpinLock};

/// Most files kept; more are skipped with a warning.
pub const MAX_FILES: usize = 32;
/// Longest name kept, in bytes.
pub const NAME_MAX: usize = 31;
const BLOCK: usize = SECTOR_SIZE;

/// A file on the disk.
#[derive(Clone, Copy)]
pub struct File {
    name: [u8; NAME_MAX],
    name_length: u8,
    /// The sector of its first data byte (the one after its header).
    start: u32,
    size: u32,
}

impl File {
    const EMPTY: File = File { name: [0; NAME_MAX], name_length: 0, start: 0, size: 0 };

    pub fn name(&self) -> &str {
        // `parse` keeps only UTF-8 names.
        core::str::from_utf8(&self.name[..self.name_length as usize]).unwrap_or("?")
    }

    pub fn size(&self) -> usize {
        self.size as usize
    }

    /// Read up to `buffer.len()` bytes from `offset` into `buffer`: whole sectors from the disk,
    /// through a 512-byte buffer. Returns the count; 0 at or past the end.
    pub fn read_at(&self, offset: usize, buffer: &mut [u8]) -> Result<usize, DiskError> {
        self.read_with(offset, buffer, ata::read)
    }

    fn read_with(&self, offset: usize, buffer: &mut [u8],
                 mut read_sector: impl FnMut(u32, &mut [u8; BLOCK]) -> Result<(), DiskError>) -> Result<usize, DiskError> {
        let count = buffer.len().min(self.size().saturating_sub(offset));
        let mut sector = [0u8; BLOCK];
        let mut done = 0;
        while done < count {
            let at = offset + done;
            read_sector(self.start + (at / BLOCK) as u32, &mut sector)?;
            let part = (BLOCK - at % BLOCK).min(count - done);
            buffer[done..done + part].copy_from_slice(&sector[at % BLOCK..at % BLOCK + part]);
            done += part;
        }
        Ok(count)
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
    /// The archive ends inside a header or a file's data (the disk's end).
    Truncated,
    /// Reading a header failed.
    Disk(DiskError),
}

impl fmt::Display for TarError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            TarError::BadMagic => f.write_str("a header without the ustar magic"),
            TarError::BadChecksum => f.write_str("a header with a bad checksum"),
            TarError::BadNumber => f.write_str("a field that is not octal"),
            TarError::Truncated => f.write_str("the archive ends early"),
            TarError::Disk(error) => write!(f, "a disk error ({error})"),
        }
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

/// Walk an archive of `sectors` sectors, each read by `read_sector`, and write its regular files
/// to `files`. Only the headers are read.
pub fn parse(sectors: u32, mut read_sector: impl FnMut(u32, &mut [u8; BLOCK]) -> Result<(), DiskError>,
             files: &mut [File; MAX_FILES]) -> Summary {
    let mut summary = Summary { count: 0, skipped: 0, error: None };
    let mut lba: u32 = 0;
    let mut header = [0u8; BLOCK];
    let stop = |mut summary: Summary, error| {
        summary.error = Some(error);
        summary
    };
    loop {
        if lba >= sectors {
            return stop(summary, TarError::Truncated);
        }
        if let Err(error) = read_sector(lba, &mut header) {
            return stop(summary, TarError::Disk(error));
        }
        if header.iter().all(|&b| b == 0) {
            return summary; // the end blocks
        }
        if &header[257..262] != b"ustar" {
            return stop(summary, TarError::BadMagic);
        }
        // The checksum: the sum of the header's bytes, with its own field counted as spaces.
        let sum: usize = header.iter().enumerate()
            .map(|(i, &b)| if (148..156).contains(&i) { b' ' as usize } else { b as usize })
            .sum();
        match octal(&header[148..156]) {
            Ok(stored) if stored == sum => {}
            Ok(_) => return stop(summary, TarError::BadChecksum),
            Err(error) => return stop(summary, error),
        }
        // `usize` is 32 bits here: a size of 4 GiB or more overflows in `octal` (BadNumber), so it
        // fits the table's u32.
        let size = match octal(&header[124..136]) {
            Ok(size) => size,
            Err(error) => return stop(summary, error),
        };
        let start = lba + 1;
        let data_sectors = size.div_ceil(BLOCK);
        if data_sectors > (sectors - start) as usize {
            return stop(summary, TarError::Truncated);
        }
        let name = text(&header[..100]);
        let regular = matches!(header[156], b'0' | 0);
        let prefix = text(&header[345..500]);
        let usable = regular && !name.is_empty() && name.len() <= NAME_MAX && prefix.is_empty()
                     && core::str::from_utf8(name).is_ok();
        if usable && summary.count < MAX_FILES {
            let file = &mut files[summary.count];
            file.name[..name.len()].copy_from_slice(name);
            file.name_length = name.len() as u8;
            file.start = start;
            file.size = size as u32;
            summary.count += 1;
        } else {
            summary.skipped += 1;
        }
        lba = start + data_sectors as u32;
    }
}

/// The files, set once by [`init`]. Leaked, so names are `'static` (a task is named after its
/// program).
static FILES: SpinLock<&'static [File]> = SpinLock::new(&[]);

/// Find the disk and read the archive's headers. Once, after `heap::init`, with interrupts off.
/// Prints a warning for skipped entries or a damaged archive; without a disk there are no files.
pub fn init() {
    let Some(sectors) = ata::init() else { return };
    let files: &'static mut [File; MAX_FILES] = Box::leak(Box::new([File::EMPTY; MAX_FILES]));
    let summary = parse(sectors, ata::read, files);
    if summary.skipped > 0 {
        crate::println!("tarfs: {} entries skipped (not a file, name over {NAME_MAX} bytes, or over {MAX_FILES} files)", summary.skipped);
    }
    if let Some(error) = summary.error {
        crate::println!("tarfs: stopped at {error}; {} files kept", summary.count);
    }
    *FILES.lock() = &files[..summary.count];
}

/// Every file, in archive order.
pub fn files() -> &'static [File] {
    without_interrupts(|| *FILES.lock())
}

/// The boot line about the disk: its size, and the files the archive holds.
pub fn summary(out: &mut dyn fmt::Write) -> fmt::Result {
    write_summary(out, ata::sectors(), files())
}

fn write_summary(out: &mut dyn fmt::Write, sectors: Option<u32>, files: &[File]) -> fmt::Result {
    let Some(sectors) = sectors else {
        return writeln!(out, "disk: none (boot with run.py to attach disk.tar)");
    };
    let bytes: usize = files.iter().map(File::size).sum();
    // Two 512-byte sectors are one KiB; no product, so no overflow for a disk of 4 GiB or more.
    const _: () = assert!(SECTOR_SIZE == 512);
    writeln!(out, "disk: ATA primary master, {sectors} sectors ({} KiB); tar: {} files, {bytes} bytes",
             sectors / 2, files.len())
}

/// The `disk` command: the boot line, how the files are reached, then each file with its size and
/// the sectors its data fills (its header is the sector before the first).
pub fn report(out: &mut dyn fmt::Write) -> fmt::Result {
    summary(out)?;
    if ata::sectors().is_none() {
        return Ok(());
    }
    writeln!(out, "mounted at /: tar, read-only, no directories")?;
    for file in files() {
        write!(out, "  {:<12} {:>8} bytes  ", file.name(), file.size)?;
        if file.size == 0 {
            writeln!(out, "no sectors")?; // the sector after its header is the next header
        } else {
            let last = file.start + (file.size as usize).div_ceil(SECTOR_SIZE) as u32 - 1;
            writeln!(out, "sectors {}-{}", file.start, last)?;
        }
    }
    Ok(())
}

/// The file called `name`.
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

    /// An archive of `(name, data, kind)` entries and the two end blocks.
    fn archive(entries: &[(&[u8], &[u8], u8)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (name, data, kind) in entries {
            bytes.extend_from_slice(&header(name, data.len(), *kind));
            bytes.extend_from_slice(data);
            bytes.resize(bytes.len().div_ceil(BLOCK) * BLOCK, 0);
        }
        bytes.resize(bytes.len() + 2 * BLOCK, 0);
        bytes
    }

    /// A "disk" over `bytes`, as `ata::read` would read it.
    fn reader(bytes: &[u8]) -> impl FnMut(u32, &mut [u8; BLOCK]) -> Result<(), DiskError> + '_ {
        move |lba, sector| {
            let at = lba as usize * BLOCK;
            sector.copy_from_slice(bytes.get(at..at + BLOCK).ok_or(DiskError::OutOfRange)?);
            Ok(())
        }
    }

    /// Parse `bytes`; the files with their contents.
    fn parsed(bytes: &[u8]) -> (Summary, Vec<(alloc::string::String, Vec<u8>)>) {
        let mut files = [File::EMPTY; MAX_FILES];
        let summary = parse((bytes.len() / BLOCK) as u32, reader(bytes), &mut files);
        let list = files[..summary.count].iter().map(|f| {
            let mut data = alloc::vec![0u8; f.size()];
            assert_eq!(f.read_with(0, &mut data, reader(bytes)), Ok(f.size()));
            (alloc::string::String::from(f.name()), data)
        }).collect();
        (summary, list)
    }

    fn names(list: &[(alloc::string::String, Vec<u8>)]) -> Vec<&str> {
        list.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test_case]
    fn the_tar_is_read_from_sectors() {
        let data = [7u8; 600]; // over one sector
        let (summary, files) = parsed(&archive(&[(b"a", b"hi", b'0'), (b"big", &data, 0), (b"empty", b"", b'0')]));
        assert_eq!(summary, Summary { count: 3, skipped: 0, error: None });
        assert_eq!(names(&files), ["a", "big", "empty"]);
        assert_eq!((files[0].1.as_slice(), files[1].1.as_slice(), files[2].1.len()), (&b"hi"[..], &data[..], 0));
    }

    #[test_case]
    fn the_tar_skips_what_it_cannot_keep() {
        let long = [b'x'; NAME_MAX + 1];
        let (summary, files) = parsed(&archive(&[(b"dir/", b"", b'5'), (&long, b"no", b'0'), (b"ok", b"yes", b'0')]));
        assert_eq!(summary, Summary { count: 1, skipped: 2, error: None });
        assert_eq!(names(&files), ["ok"]);
    }

    #[test_case]
    fn the_tar_stops_at_a_bad_header() {
        let good = archive(&[(b"a", b"1", b'0'), (b"b", b"2", b'0')]);
        let mut bad_sum = good.clone();
        bad_sum[BLOCK * 2] ^= 1; // the second header's name: the checksum no longer matches
        let (summary, files) = parsed(&bad_sum);
        assert_eq!(summary.error, Some(TarError::BadChecksum));
        assert_eq!(names(&files), ["a"], "the files before it are kept");

        let mut bad_magic = good.clone();
        bad_magic[257] = b'x';
        assert_eq!(parsed(&bad_magic).0, Summary { count: 0, skipped: 0, error: Some(TarError::BadMagic) });

        assert_eq!(parsed(&good[..BLOCK]).0.error, Some(TarError::Truncated), "a header without its data");
        assert_eq!(parsed(&good[..BLOCK * 4]).0.error, Some(TarError::Truncated), "no end blocks");
        let mut files = [File::EMPTY; MAX_FILES];
        let failing = |_, _: &mut [u8; BLOCK]| Err(DiskError::Device);
        assert_eq!(parse(10, failing, &mut files).error, Some(TarError::Disk(DiskError::Device)));
    }

    #[test_case]
    fn read_at_reads_any_part() {
        let data: Vec<u8> = (0..1300u32).map(|i| i as u8).collect();
        let bytes = archive(&[(b"f", &data, b'0')]);
        let mut files = [File::EMPTY; MAX_FILES];
        parse((bytes.len() / BLOCK) as u32, reader(&bytes), &mut files);
        let mut buffer = [0u8; 100];
        assert_eq!(files[0].read_with(480, &mut buffer, reader(&bytes)), Ok(100), "across a sector boundary");
        assert_eq!(buffer[..], data[480..580]);
        assert_eq!(files[0].read_with(1250, &mut buffer, reader(&bytes)), Ok(50), "up to the end");
        assert_eq!(buffer[..50], data[1250..]);
        assert_eq!(files[0].read_with(1300, &mut buffer, reader(&bytes)), Ok(0), "at the end");
        assert_eq!(files[0].read_with(5000, &mut buffer, reader(&bytes)), Ok(0), "past the end");
    }

    #[test_case]
    fn octal_fields() {
        assert_eq!(octal(b"00000000017\0"), Ok(15));
        assert_eq!(octal(b"  17 \0"), Ok(15));
        assert_eq!(octal(b"0000008\0"), Err(TarError::BadNumber));
        assert_eq!(octal(b"\0\0\0"), Err(TarError::BadNumber));
        assert_eq!(octal(b"37777777777\0"), Ok(u32::MAX as usize), "the largest size kept");
        assert_eq!(octal(b"40000000000\0"), Err(TarError::BadNumber), "4 GiB does not fit");
    }

    #[test_case]
    fn the_summary_names_the_disk_and_its_files() {
        let mut text = crate::testing::Text::new();
        write_summary(&mut text, None, &[]).unwrap();
        assert_eq!(text.as_str(), "disk: none (boot with run.py to attach disk.tar)\n");
        let mut text = crate::testing::Text::new();
        let mut file = File::EMPTY;
        file.size = 1000;
        write_summary(&mut text, Some(40), &[file, file]).unwrap();
        assert_eq!(text.as_str(), "disk: ATA primary master, 40 sectors (20 KiB); tar: 2 files, 2000 bytes\n");
        let mut text = crate::testing::Text::new();
        write_summary(&mut text, Some(u32::MAX), &[]).unwrap();
        assert_eq!(text.as_str(), "disk: ATA primary master, 4294967295 sectors (2147483647 KiB); tar: 0 files, 0 bytes\n",
                   "no overflow past 4 GiB");
    }

    #[test_case]
    fn the_report_lists_every_file() {
        // Longer than a `Text`: keep the lines' starts.
        struct Lines(Vec<alloc::string::String>);
        impl fmt::Write for Lines {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                for (i, piece) in text.split('\n').enumerate() {
                    if i > 0 || self.0.is_empty() {
                        self.0.push(alloc::string::String::new());
                    }
                    self.0.last_mut().unwrap().push_str(piece);
                }
                Ok(())
            }
        }
        let mut lines = Lines(Vec::new());
        report(&mut lines).unwrap();
        let lines: Vec<&str> = lines.0.iter().map(|line| line.as_str()).filter(|line| !line.is_empty()).collect();
        assert_eq!(lines.len(), 2 + files().len(), "{lines:?}");
        assert!(lines[0].starts_with("disk: ATA primary master, "));
        assert_eq!(lines[1], "mounted at /: tar, read-only, no directories");
        assert!(lines[2].starts_with("  hello ") && lines[2].contains(" sectors 1-"), "{}", lines[2]);
    }

    #[test_case]
    fn the_files_are_on_the_disk() {
        let names: Vec<&str> = files().iter().map(|f| f.name()).collect();
        assert_eq!(names, ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh", "hello.txt"]);
        let last = files().last().unwrap();
        assert!(last.start as usize + last.size().div_ceil(BLOCK) <= ata::sectors().unwrap() as usize,
                "the last file ends inside the disk");
        let mut text = [0u8; 20];
        assert_eq!(find("hello.txt").unwrap().read_at(0, &mut text), Ok(20));
        assert_eq!(&text, b"Hello from the disk.");
        let mut magic = [0u8; 4];
        find("hello").unwrap().read_at(0, &mut magic).unwrap();
        assert_eq!(&magic, b"\x7fELF");
    }
}
