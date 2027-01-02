//! The file system on the disk: ext2 (step 15 reads it, step 17 writes it).
//!
//! `run.py` builds the image with `mke2fs -d` (1 KiB blocks, 128-byte inodes, only the `filetype`
//! feature). The disk is read and written in 512-byte sectors (`ata.rs`); a block is two of them.
//! Nothing here puts a whole block on the kernel stack: data, block pointers and inodes go one
//! sector at a time, and a directory block goes into a heap buffer. The code takes a [`Disk`], so
//! the tests can give it an image in memory.
//!
//! Writing (step 17): blocks and inodes are found in their groups' bitmaps; the free counts live on
//! the disk (superblock and group descriptors) and are changed there, never cached. One sleeping
//! lock, [`FS`], is held for each whole operation, reads included, so no task sees a half-changed
//! bitmap or directory. See `docs/kernel/ext2.md`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::ata::{self, DiskError, SECTOR_SIZE};
use crate::sync::{without_interrupts, SleepLock, SpinLock};

/// Longest path, in bytes (`PATH_MAX` for now).
pub const PATH_MAX: usize = 255;
/// Longest name in a directory, in bytes.
pub const NAME_MAX: usize = 255;
/// The inode of `/`.
pub const ROOT: u32 = 2;
const BLOCK_SIZE: usize = 1024;
const SECTORS_PER_BLOCK: u32 = (BLOCK_SIZE / SECTOR_SIZE) as u32;
/// Block pointers in one indirect block.
const POINTERS: u32 = (BLOCK_SIZE / 4) as u32;
const DIRECT: u32 = 12;
/// Blocks or inodes in a group at most: the bits in one 1 KiB bitmap block.
const GROUP_MAX: u32 = (BLOCK_SIZE * 8) as u32;
const MAGIC: u16 = 0xEF53;
/// `s_feature_incompat`: dirents hold the file type. The only incompatible feature read here.
const INCOMPAT_FILETYPE: u32 = 0x0002;
/// Bytes of an inode read here (the revision 0 inode; a bigger one adds fields after these).
const INODE_BYTES: usize = 128;
/// Most links to one inode (`EXT2_LINK_MAX`): a directory's `..` entries count.
const LINK_MAX: u16 = 32000;
/// The dirent file types this kernel writes.
const KIND_FILE: u8 = 1;
const KIND_DIR: u8 = 2;

/// A "read sector" function: sector number (LBA) into the buffer.
pub trait ReadSector: FnMut(u32, &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {}
impl<F: FnMut(u32, &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError>> ReadSector for F {}

/// Sectors to read and write (step 17): the ATA disk, or an image in memory in the tests.
pub trait Disk {
    fn read(&mut self, lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError>;
    fn write(&mut self, lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), DiskError>;
    /// Make what was written durable (the drive's cache). Nothing to do for memory.
    fn flush(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}

/// The disk's reading half, as the read-only code takes it.
fn reader<D: Disk>(disk: &mut D) -> impl ReadSector + '_ {
    move |lba: u32, buffer: &mut [u8; SECTOR_SIZE]| disk.read(lba, buffer)
}

/// The ATA primary master.
pub struct Ata;

impl Disk for Ata {
    fn read(&mut self, lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {
        ata::read(lba, buffer)
    }

    fn write(&mut self, lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), DiskError> {
        ata::write(lba, buffer)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        ata::flush()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsError {
    /// No disk, or not an ext2 this kernel reads.
    NotMounted,
    /// No such name.
    NotFound,
    /// A component of the path names something that is not a directory.
    NotADirectory,
    /// A path over [`PATH_MAX`] bytes, or a name over [`NAME_MAX`].
    NameTooLong,
    /// Past what this kernel reads or writes: triple-indirect blocks, or a file of 4 GiB or more.
    TooBig,
    /// The file system contradicts itself (a pointer past the end, a broken dirent, a free bit
    /// freed again).
    Damaged,
    /// A directory offset past the directory's end.
    BadOffset,
    /// The buffer cannot hold even the first `getdents` record.
    TooSmall,
    /// No free block or inode (step 17).
    NoSpace,
    /// The name exists already.
    Exists,
    /// A directory holds more than `.` and `..`.
    NotEmpty,
    /// A directory where a file is needed (`unlink`, writing).
    IsADirectory,
    /// `.` or `..` as the last component where a new or removed name is needed.
    Invalid,
    /// In use: `/`, or some process's cwd (`rmdir`).
    Busy,
    /// The parent has [`LINK_MAX`] links already.
    TooManyLinks,
    Disk(DiskError),
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            FsError::NotMounted => f.write_str("no file system"),
            FsError::NotFound => f.write_str("not found"),
            FsError::NotADirectory => f.write_str("not a directory"),
            FsError::NameTooLong => write!(f, "path over {PATH_MAX} bytes"),
            FsError::TooBig => f.write_str("file too big for this kernel"),
            FsError::Damaged => f.write_str("the file system is damaged"),
            FsError::BadOffset => f.write_str("past the end of the directory"),
            FsError::TooSmall => f.write_str("buffer too small for the next directory entry"),
            FsError::NoSpace => f.write_str("no space left on the disk"),
            FsError::Exists => f.write_str("exists"),
            FsError::NotEmpty => f.write_str("directory not empty"),
            FsError::IsADirectory => f.write_str("is a directory"),
            FsError::Invalid => f.write_str("invalid name"),
            FsError::Busy => f.write_str("in use"),
            FsError::TooManyLinks => f.write_str("too many links"),
            FsError::Disk(error) => write!(f, "disk error: {error}"),
        }
    }
}

impl From<DiskError> for FsError {
    fn from(error: DiskError) -> Self {
        FsError::Disk(error)
    }
}

/// Why the superblock was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuperError {
    BadMagic(u16),
    Revision(u32),
    BlockSize(u32),
    InodeSize(u16),
    /// Blocks or inodes per group of 0.
    EmptyGroups,
    /// More blocks or inodes per group than one bitmap block has bits for.
    GroupTooBig,
    /// `s_first_data_block` is not 1 (the only value with 1 KiB blocks).
    FirstDataBlock(u32),
    /// More blocks than the disk has sectors for.
    PastTheDisk,
    Features(u32),
}

impl fmt::Display for SuperError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            SuperError::BadMagic(magic) => write!(f, "not ext2 (magic {magic:#06x}, expected {MAGIC:#06x})"),
            SuperError::Revision(revision) => write!(f, "ext2 revision {revision} (only 1 is read)"),
            SuperError::BlockSize(size) => write!(f, "{size}-byte blocks (only {BLOCK_SIZE} are read)"),
            SuperError::InodeSize(size) => write!(f, "inode size {size}"),
            SuperError::EmptyGroups => f.write_str("0 blocks or inodes per group"),
            SuperError::GroupTooBig => write!(f, "over {GROUP_MAX} blocks or inodes per group"),
            SuperError::FirstDataBlock(block) => write!(f, "first data block {block} (1 with {BLOCK_SIZE}-byte blocks)"),
            SuperError::PastTheDisk => f.write_str("more blocks than the disk holds"),
            SuperError::Features(bits) => write!(f, "unsupported ext2 features {bits:#x}"),
        }
    }
}

/// What the superblock and the block group descriptors say that never changes. The free counts
/// change with every allocation, so they stay on the disk ([`Fs::free_counts`]).
pub struct Fs {
    pub inodes_count: u32,
    pub blocks_count: u32,
    first_data_block: u32,
    blocks_per_group: u32,
    inodes_per_group: u32,
    inode_size: u32,
    /// The first inode a new file may get (`s_first_ino`, 11): those below are reserved.
    first_inode: u32,
    /// Each group's block bitmap, inode bitmap and inode table: their first blocks.
    block_bitmaps: Vec<u32>,
    inode_bitmaps: Vec<u32>,
    inode_tables: Vec<u32>,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// A count changed by `delta`; `Damaged` if it would leave 0..=u16/u32::MAX.
fn adjust(value: u32, delta: i32, max: u32) -> Result<u32, FsError> {
    let new = value as i64 + delta as i64;
    if new < 0 || new > max as i64 {
        return Err(FsError::Damaged);
    }
    Ok(new as u32)
}

/// The bytes a dirent with a name of `length` bytes needs: 8 header bytes and the name, to 4.
fn record_need(length: usize) -> usize {
    (8 + length).next_multiple_of(4)
}

/// `(parent, name)` of a path for creating or removing its last component: trailing `/` dropped;
/// the parent is `.` for a bare name, `/` for `/name`. `Invalid` for `.` and `..`, `Busy` for `/`,
/// `NotFound` for an empty path, `NameTooLong` past [`NAME_MAX`].
pub fn split(path: &str) -> Result<(&str, &str), FsError> {
    if path.is_empty() {
        return Err(FsError::NotFound);
    }
    if path.len() > PATH_MAX {
        return Err(FsError::NameTooLong);
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(FsError::Busy); // `/` itself
    }
    let (parent, name) = match trimmed.rfind('/') {
        Some(at) => (&trimmed[..at], &trimmed[at + 1..]),
        None => (".", trimmed),
    };
    let parent = if parent.is_empty() { "/" } else { parent };
    if name == "." || name == ".." {
        return Err(FsError::Invalid);
    }
    if name.len() > NAME_MAX {
        return Err(FsError::NameTooLong);
    }
    Ok((parent, name))
}

impl Fs {
    /// Check the superblock (the 1024 bytes at byte 1024 of the disk) against what this kernel
    /// reads. The group tables come later ([`Fs::read_groups`]).
    pub fn parse_super(bytes: &[u8; 1024], disk_sectors: u32) -> Result<Fs, SuperError> {
        let magic = u16_at(bytes, 56);
        if magic != MAGIC {
            return Err(SuperError::BadMagic(magic));
        }
        let revision = u32_at(bytes, 76);
        if revision != 1 {
            return Err(SuperError::Revision(revision));
        }
        let log = u32_at(bytes, 24);
        if log != 0 {
            return Err(SuperError::BlockSize(1024u32.checked_shl(log).unwrap_or(0)));
        }
        let inode_size = u16_at(bytes, 88);
        if (inode_size as usize) < INODE_BYTES || !inode_size.is_power_of_two() || inode_size as usize > BLOCK_SIZE {
            return Err(SuperError::InodeSize(inode_size));
        }
        let incompat = u32_at(bytes, 96);
        if incompat & !INCOMPAT_FILETYPE != 0 {
            return Err(SuperError::Features(incompat & !INCOMPAT_FILETYPE));
        }
        let (blocks_per_group, inodes_per_group) = (u32_at(bytes, 32), u32_at(bytes, 40));
        if blocks_per_group == 0 || inodes_per_group == 0 {
            return Err(SuperError::EmptyGroups);
        }
        // One bitmap block per group: this also keeps `index × inode_size` in `read_inode` in range.
        if blocks_per_group > GROUP_MAX || inodes_per_group > GROUP_MAX {
            return Err(SuperError::GroupTooBig);
        }
        let first_data_block = u32_at(bytes, 20);
        if first_data_block != 1 {
            return Err(SuperError::FirstDataBlock(first_data_block));
        }
        let blocks_count = u32_at(bytes, 4);
        // The superblock and the group table must fit (so `groups` cannot go below 0).
        if blocks_count <= first_data_block + 1 || blocks_count as u64 * SECTORS_PER_BLOCK as u64 > disk_sectors as u64 {
            return Err(SuperError::PastTheDisk);
        }
        Ok(Fs {
            inodes_count: u32_at(bytes, 0),
            blocks_count,
            first_data_block,
            blocks_per_group,
            inodes_per_group,
            inode_size: inode_size as u32,
            first_inode: u32_at(bytes, 84).max(ROOT + 1),
            block_bitmaps: Vec::new(),
            inode_bitmaps: Vec::new(),
            inode_tables: Vec::new(),
        })
    }

    /// The number of block groups.
    pub fn groups(&self) -> u32 {
        (self.blocks_count - self.first_data_block).div_ceil(self.blocks_per_group)
    }

    /// The first block of the group descriptor table: the block after the superblock's.
    fn group_table(&self) -> u32 {
        self.first_data_block + 1
    }

    /// Read the block group descriptor table for each group's bitmaps and inode table. 32 bytes
    /// a group, so 16 a sector.
    pub fn read_groups(&mut self, read: &mut impl ReadSector) -> Result<(), FsError> {
        let mut sector = [0u8; SECTOR_SIZE];
        let mut loaded = u32::MAX;
        let (mut block_bitmaps, mut inode_bitmaps, mut tables) = (Vec::new(), Vec::new(), Vec::new());
        for group in 0..self.groups() {
            let byte = group * 32;
            let lba = self.sector(self.group_table(), byte)?;
            if lba != loaded {
                read(lba, &mut sector)?;
                loaded = lba;
            }
            let at = byte as usize % SECTOR_SIZE;
            let [block_bitmap, inode_bitmap, inode_table] = [0, 4, 8].map(|field| u32_at(&sector, at + field));
            for block in [block_bitmap, inode_bitmap, inode_table] {
                if block == 0 || block >= self.blocks_count {
                    return Err(FsError::Damaged);
                }
            }
            block_bitmaps.push(block_bitmap);
            inode_bitmaps.push(inode_bitmap);
            tables.push(inode_table);
        }
        (self.block_bitmaps, self.inode_bitmaps, self.inode_tables) = (block_bitmaps, inode_bitmaps, tables);
        Ok(())
    }

    /// The sector holding byte `byte` of block `block`.
    fn sector(&self, block: u32, byte: u32) -> Result<u32, FsError> {
        if block >= self.blocks_count {
            return Err(FsError::Damaged);
        }
        Ok(block * SECTORS_PER_BLOCK + byte / SECTOR_SIZE as u32)
    }

    /// (free blocks, free inodes) from the superblock on the disk.
    pub fn free_counts(&self, read: &mut impl ReadSector) -> Result<(u32, u32), FsError> {
        let mut sector = [0u8; SECTOR_SIZE];
        read(2, &mut sector)?; // byte 1024: the superblock's first half
        Ok((u32_at(&sector, 12), u32_at(&sector, 16)))
    }

    /// Where inode `number` lies: its sector and its byte in that sector.
    fn inode_place(&self, number: u32) -> Result<(u32, usize), FsError> {
        if number == 0 || number > self.inodes_count {
            return Err(FsError::Damaged);
        }
        let index = number - 1;
        let table = *self.inode_tables.get((index / self.inodes_per_group) as usize).ok_or(FsError::Damaged)?;
        let byte = (index % self.inodes_per_group) * self.inode_size;
        let block = table + byte / BLOCK_SIZE as u32;
        // The inode size is a power of two from 128 up, so an inode never crosses a sector.
        Ok((self.sector(block, byte % BLOCK_SIZE as u32)?, byte as usize % SECTOR_SIZE))
    }

    /// Read inode `number`: its group's inode table, one sector.
    pub fn read_inode(&self, read: &mut impl ReadSector, number: u32) -> Result<Inode, FsError> {
        let (lba, at) = self.inode_place(number)?;
        let mut sector = [0u8; SECTOR_SIZE];
        read(lba, &mut sector)?;
        let raw = &sector[at..at + INODE_BYTES];
        let mut blocks = [0u32; 15];
        for (i, pointer) in blocks.iter_mut().enumerate() {
            *pointer = u32_at(raw, 40 + 4 * i);
        }
        let inode = Inode {
            number,
            mode: u16_at(raw, 0),
            uid: u16_at(raw, 2),
            size: u32_at(raw, 4),
            atime: u32_at(raw, 8),
            ctime: u32_at(raw, 12),
            mtime: u32_at(raw, 16),
            dtime: u32_at(raw, 20),
            gid: u16_at(raw, 24),
            links: u16_at(raw, 26),
            sectors: u32_at(raw, 28),
            blocks,
        };
        if inode.is_file() && u32_at(raw, 108) != 0 {
            return Err(FsError::TooBig); // `i_size_high`: 4 GiB or more
        }
        Ok(inode)
    }

    /// Up to `buffer.len()` bytes of `inode` from `offset`; the count, 0 at or past the end.
    /// Sector by sector. The last pointer sector read is kept for each level (single and the
    /// second level of double indirect in one slot, the top of double indirect in the other), so a
    /// run of blocks reads each pointer sector once.
    pub fn read_at(&self, read: &mut impl ReadSector, inode: &Inode, offset: usize, buffer: &mut [u8]) -> Result<usize, FsError> {
        let size = inode.size as usize;
        if offset >= size || buffer.is_empty() {
            return Ok(0);
        }
        let end = size.min(offset + buffer.len());
        let mut pointers = [Pointers::EMPTY, Pointers::EMPTY];
        let mut data = [0u8; SECTOR_SIZE];
        let mut at = offset;
        while at < end {
            let block = self.block_of(read, inode, (at / BLOCK_SIZE) as u32, &mut pointers)?;
            let in_block = at % BLOCK_SIZE;
            let in_sector = in_block % SECTOR_SIZE;
            let count = (SECTOR_SIZE - in_sector).min(end - at);
            let part = &mut buffer[at - offset..at - offset + count];
            if block == 0 {
                part.fill(0); // a hole
            } else {
                read(self.sector(block, in_block as u32)?, &mut data)?;
                part.copy_from_slice(&data[in_sector..in_sector + count]);
            }
            at += count;
        }
        Ok(end - offset)
    }

    /// The disk block holding block `index` of the file (0: a hole).
    /// `pointers[0]` keeps the top sector of the double-indirect block, `pointers[1]` the last one
    /// below it (or of the single-indirect block).
    fn block_of(&self, read: &mut impl ReadSector, inode: &Inode, index: u32, pointers: &mut [Pointers; 2]) -> Result<u32, FsError> {
        let [top, low] = pointers;
        let block = if index < DIRECT {
            inode.blocks[index as usize]
        } else if index < DIRECT + POINTERS {
            self.pointer(read, inode.blocks[12], index - DIRECT, low)?
        } else if index < DIRECT + POINTERS + POINTERS * POINTERS {
            let rest = index - DIRECT - POINTERS;
            let level = self.pointer(read, inode.blocks[13], rest / POINTERS, top)?;
            self.pointer(read, level, rest % POINTERS, low)?
        } else {
            return Err(FsError::TooBig); // triple indirect
        };
        if block >= self.blocks_count {
            return Err(FsError::Damaged);
        }
        Ok(block)
    }

    /// Pointer `index` in the indirect block `block` (0: a hole, so 0).
    fn pointer(&self, read: &mut impl ReadSector, block: u32, index: u32, pointers: &mut Pointers) -> Result<u32, FsError> {
        if block == 0 {
            return Ok(0);
        }
        let byte = index * 4;
        let lba = self.sector(block, byte)?;
        if lba != pointers.lba {
            read(lba, &mut pointers.sector)?;
            pointers.lba = lba;
        }
        Ok(u32_at(&pointers.sector, byte as usize % SECTOR_SIZE))
    }

    /// Call `visit` for each entry of directory `dir` (inode 0 entries skipped), until it returns
    /// false.
    pub fn entries(&self, read: &mut impl ReadSector, dir: &Inode, mut visit: impl FnMut(&Entry) -> bool) -> Result<(), FsError> {
        self.entries_from(read, dir, 0, |entry, _| visit(entry))
    }

    /// As [`Fs::entries`], from byte `offset` of the directory, and `visit` also gets the offset of
    /// the record after the entry (`getdents`' `d_off`). An `offset` inside a record goes on from
    /// the next record (step 17: an `unlink` merges a record into the one before it, so an offset
    /// `getdents` handed out can end up inside a record, as on Linux). Past the size: `BadOffset`.
    /// A block at a time into a heap buffer: a dirent may span the block's two sectors.
    pub fn entries_from(&self, read: &mut impl ReadSector, dir: &Inode, offset: u32, mut visit: impl FnMut(&Entry, u32) -> bool) -> Result<(), FsError> {
        if !dir.is_dir() {
            return Err(FsError::NotADirectory);
        }
        if offset > dir.size {
            return Err(FsError::BadOffset);
        }
        let mut block: Box<[u8; BLOCK_SIZE]> = Box::new([0; BLOCK_SIZE]);
        let mut base = offset as usize / BLOCK_SIZE * BLOCK_SIZE;
        // Records starting before this byte of the first block are walked over, not visited.
        let mut skip = offset as usize % BLOCK_SIZE;
        while base < dir.size as usize {
            if self.read_at(read, dir, base, &mut block[..])? != BLOCK_SIZE {
                return Err(FsError::Damaged); // a directory is whole blocks
            }
            let mut at = 0;
            while at < BLOCK_SIZE {
                let (length, name_length) = record_at(&block[..], at)?;
                if at < skip {
                    at += length;
                    continue;
                }
                let inode = u32_at(&block[..], at);
                if inode != 0 {
                    let entry = Entry { inode, kind: block[at + 7], name: &block[at + 8..at + 8 + name_length] };
                    if !visit(&entry, (base + at + length) as u32) {
                        return Ok(());
                    }
                }
                at += length;
            }
            skip = 0;
            base += BLOCK_SIZE;
        }
        Ok(())
    }

    /// `getdents` records ([`dirent_record`]) of directory `dir` from byte `offset`, each given to
    /// `emit`, while they fit in `room` bytes. Returns the bytes emitted and the offset to go on
    /// from (`offset` if nothing was left). `TooSmall` if not even the first record fits.
    pub fn dirents_at(&self, read: &mut impl ReadSector, dir: &Inode, offset: u32, room: usize, mut emit: impl FnMut(&[u8])) -> Result<(usize, u32), FsError> {
        let (mut used, mut end, mut too_small) = (0, offset, false);
        let mut record = [0u8; DIRENT_MAX];
        self.entries_from(read, dir, offset, |entry, next| {
            let length = dirent_record(entry, next, &mut record);
            if used + length > room {
                too_small = used == 0;
                return false;
            }
            emit(&record[..length]);
            used += length;
            end = next;
            true
        })?;
        if too_small {
            return Err(FsError::TooSmall);
        }
        Ok((used, end))
    }

    /// The inode `path` names, a relative path taken from `/` ([`Fs::lookup_from`] from inode 2).
    pub fn lookup(&self, read: &mut impl ReadSector, path: &str) -> Result<Inode, FsError> {
        self.lookup_from(read, ROOT, path)
    }

    /// The inode `path` names: an absolute path from `/`, a relative one from the directory inode
    /// `start` (the cwd). Repeated `/` count as one; a trailing `/` needs a directory; a component before
    /// the last that is not a directory gives `NotADirectory`, a missing one `NotFound`.
    pub fn lookup_from(&self, read: &mut impl ReadSector, start: u32, path: &str) -> Result<Inode, FsError> {
        if path.len() > PATH_MAX {
            return Err(FsError::NameTooLong);
        }
        if path.is_empty() {
            return Err(FsError::NotFound);
        }
        let mut inode = self.read_inode(read, if path.starts_with('/') { ROOT } else { start })?;
        for word in path.split('/').filter(|word| !word.is_empty()) {
            let number = self.find(read, &inode, word.as_bytes())?.ok_or(FsError::NotFound)?;
            inode = self.read_inode(read, number)?;
        }
        if path.ends_with('/') && !inode.is_dir() {
            return Err(FsError::NotADirectory);
        }
        Ok(inode)
    }

    /// The inode number of `name` in directory `dir`, if there is one.
    fn find(&self, read: &mut impl ReadSector, dir: &Inode, name: &[u8]) -> Result<Option<u32>, FsError> {
        let mut found = None;
        self.entries(read, dir, |entry| {
            if entry.name == name {
                found = Some(entry.inode);
            }
            found.is_none()
        })?;
        Ok(found)
    }

    // ---------------------------------------------------------------- writing (step 17)

    /// Change bytes of sector `lba`: read it, let `change` edit it, write it back.
    fn modify(&self, disk: &mut impl Disk, lba: u32, change: impl FnOnce(&mut [u8; SECTOR_SIZE]) -> Result<(), FsError>) -> Result<(), FsError> {
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read(lba, &mut sector)?;
        change(&mut sector)?;
        disk.write(lba, &sector)?;
        Ok(())
    }

    /// Add `blocks` and `inodes` to the free counts of the superblock and of group `group`, and
    /// `dirs` to the group's count of directories.
    fn count(&self, disk: &mut impl Disk, group: u32, blocks: i32, inodes: i32, dirs: i32) -> Result<(), FsError> {
        let byte = group * 32;
        self.modify(disk, self.sector(self.group_table(), byte)?, |sector| {
            let at = byte as usize % SECTOR_SIZE;
            for (field, delta) in [(12, blocks), (14, inodes), (16, dirs)] {
                let value = adjust(u16_at(sector, at + field) as u32, delta, u16::MAX as u32)?;
                put_u16(sector, at + field, value as u16);
            }
            Ok(())
        })?;
        self.modify(disk, 2, |sector| {
            let (free_blocks, free_inodes) = (adjust(u32_at(sector, 12), blocks, self.blocks_count)?,
                                              adjust(u32_at(sector, 16), inodes, self.inodes_count)?);
            put_u32(sector, 12, free_blocks);
            put_u32(sector, 16, free_inodes);
            Ok(())
        })
    }

    /// Set the first clear bit below `bits` in the bitmap block `bitmap`, from bit `from` on;
    /// its index, or `None` if all are set. Sector by sector.
    fn take_bit(&self, disk: &mut impl Disk, bitmap: u32, bits: u32, from: u32) -> Result<Option<u32>, FsError> {
        let mut sector = [0u8; SECTOR_SIZE];
        let bits_per_sector = (SECTOR_SIZE * 8) as u32;
        let mut first = from / bits_per_sector;
        while first * bits_per_sector < bits {
            let lba = self.sector(bitmap, first * SECTOR_SIZE as u32)?;
            disk.read(lba, &mut sector)?;
            let start = first * bits_per_sector;
            for bit in from.max(start)..bits.min(start + bits_per_sector) {
                let (byte, mask) = (((bit - start) / 8) as usize, 1u8 << (bit % 8));
                if sector[byte] & mask == 0 {
                    sector[byte] |= mask;
                    disk.write(lba, &sector)?;
                    return Ok(Some(bit));
                }
            }
            first += 1;
        }
        Ok(None)
    }

    /// Clear bit `bit` of the bitmap block `bitmap`; `Damaged` if it was clear.
    fn clear_bit(&self, disk: &mut impl Disk, bitmap: u32, bit: u32) -> Result<(), FsError> {
        let lba = self.sector(bitmap, bit / 8)?;
        self.modify(disk, lba, |sector| {
            let (byte, mask) = ((bit / 8) as usize % SECTOR_SIZE, 1u8 << (bit % 8));
            if sector[byte] & mask == 0 {
                return Err(FsError::Damaged);
            }
            sector[byte] &= !mask;
            Ok(())
        })
    }

    /// Blocks in group `group`: the last one may be short.
    fn blocks_in(&self, group: u32) -> u32 {
        (self.blocks_count - self.first_data_block - group * self.blocks_per_group).min(self.blocks_per_group)
    }

    /// The group of inode `number`.
    fn group_of_inode(&self, number: u32) -> u32 {
        (number - 1) / self.inodes_per_group
    }

    /// A free block, from group `goal` on (then around), marked used and counted; zero-filled.
    fn alloc_block(&self, disk: &mut impl Disk, goal: u32) -> Result<u32, FsError> {
        let groups = self.groups();
        for step in 0..groups {
            let group = (goal + step) % groups;
            if let Some(bit) = self.take_bit(disk, self.block_bitmaps[group as usize], self.blocks_in(group), 0)? {
                let block = self.first_data_block + group * self.blocks_per_group + bit;
                self.count(disk, group, -1, 0, 0)?;
                let zeros = [0u8; SECTOR_SIZE];
                for half in 0..SECTORS_PER_BLOCK {
                    disk.write(block * SECTORS_PER_BLOCK + half, &zeros)?;
                }
                return Ok(block);
            }
        }
        Err(FsError::NoSpace)
    }

    /// Give block `block` back.
    fn free_block(&self, disk: &mut impl Disk, block: u32) -> Result<(), FsError> {
        if block < self.first_data_block || block >= self.blocks_count {
            return Err(FsError::Damaged);
        }
        let index = block - self.first_data_block;
        let group = index / self.blocks_per_group;
        self.clear_bit(disk, self.block_bitmaps[group as usize], index % self.blocks_per_group)?;
        self.count(disk, group, 1, 0, 0)
    }

    /// A free inode number, from group `goal` on, marked used and counted (and the group's
    /// directories, for a directory). Numbers below `s_first_ino` are never handed out.
    fn alloc_inode(&self, disk: &mut impl Disk, goal: u32, dir: bool) -> Result<u32, FsError> {
        let groups = self.groups();
        for step in 0..groups {
            let group = (goal + step) % groups;
            let first = group * self.inodes_per_group; // number - 1 of the group's first inode
            let from = (self.first_inode - 1).saturating_sub(first);
            let bits = self.inodes_per_group.min(self.inodes_count - first);
            if let Some(bit) = self.take_bit(disk, self.inode_bitmaps[group as usize], bits, from)? {
                self.count(disk, group, 0, -1, dir as i32)?;
                return Ok(first + bit + 1);
            }
        }
        Err(FsError::NoSpace)
    }

    /// Give inode `number` back: its bit, the counts, and `i_dtime` (the time it was deleted).
    fn free_inode(&self, disk: &mut impl Disk, inode: &mut Inode) -> Result<(), FsError> {
        let group = self.group_of_inode(inode.number);
        self.clear_bit(disk, self.inode_bitmaps[group as usize], (inode.number - 1) % self.inodes_per_group)?;
        self.count(disk, group, 0, 1, -(inode.is_dir() as i32))?;
        inode.links = 0;
        inode.dtime = crate::rtc::now().max(1); // non-zero: `release` sees it was freed
        self.write_inode(disk, inode)
    }

    /// Write the fields this kernel knows back into the inode's sector; the others (flags,
    /// generation, ACL, `i_size_high`) stay.
    fn write_inode(&self, disk: &mut impl Disk, inode: &Inode) -> Result<(), FsError> {
        let (lba, at) = self.inode_place(inode.number)?;
        self.modify(disk, lba, |sector| {
            let raw = &mut sector[at..at + INODE_BYTES];
            put_u16(raw, 0, inode.mode);
            put_u16(raw, 2, inode.uid);
            put_u32(raw, 4, inode.size);
            put_u32(raw, 8, inode.atime);
            put_u32(raw, 12, inode.ctime);
            put_u32(raw, 16, inode.mtime);
            put_u32(raw, 20, inode.dtime);
            put_u16(raw, 24, inode.gid);
            put_u16(raw, 26, inode.links);
            put_u32(raw, 28, inode.sectors);
            for (i, pointer) in inode.blocks.iter().enumerate() {
                put_u32(raw, 40 + 4 * i, *pointer);
            }
            Ok(())
        })
    }

    /// A new inode on the disk: all of it zeroed, then `mode`, `links` and the times.
    fn new_inode(&self, disk: &mut impl Disk, number: u32, mode: u16, links: u16) -> Result<Inode, FsError> {
        let (lba, at) = self.inode_place(number)?;
        let bytes = (self.inode_size as usize).min(SECTOR_SIZE);
        self.modify(disk, lba, |sector| {
            sector[at..at + bytes].fill(0);
            Ok(())
        })?;
        let now = crate::rtc::now();
        let inode = Inode { number, mode, uid: 0, gid: 0, size: 0, links, sectors: 0, atime: now, mtime: now, ctime: now,
                            dtime: 0, blocks: [0; 15] };
        self.write_inode(disk, &inode)?;
        Ok(inode)
    }

    /// Pointer `index` of the indirect block `block`; with `allocate`, a 0 there gets a new block
    /// (counted in `inode.sectors`). Returns the pointer (0 only without `allocate`).
    fn slot(&self, disk: &mut impl Disk, inode: &mut Inode, block: u32, index: u32, allocate: bool) -> Result<u32, FsError> {
        let byte = index * 4;
        let lba = self.sector(block, byte)?;
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read(lba, &mut sector)?;
        let at = byte as usize % SECTOR_SIZE;
        let pointer = u32_at(&sector, at);
        if pointer != 0 || !allocate {
            if pointer >= self.blocks_count {
                return Err(FsError::Damaged);
            }
            return Ok(pointer);
        }
        let new = self.alloc_block(disk, self.group_of_inode(inode.number))?;
        inode.sectors += SECTORS_PER_BLOCK;
        put_u32(&mut sector, at, new);
        disk.write(lba, &sector)?;
        Ok(new)
    }

    /// A top-level pointer of the inode (direct, or the single- or double-indirect block); with
    /// `allocate`, a 0 there gets a new block.
    fn top(&self, disk: &mut impl Disk, inode: &mut Inode, which: usize, allocate: bool) -> Result<u32, FsError> {
        if inode.blocks[which] == 0 && allocate {
            inode.blocks[which] = self.alloc_block(disk, self.group_of_inode(inode.number))?;
            inode.sectors += SECTORS_PER_BLOCK;
        }
        Ok(inode.blocks[which])
    }

    /// The disk block holding block `index` of the file; with `allocate`, missing blocks (the data
    /// block and the indirect blocks on the way) are allocated, zero-filled. Without it, 0 for a
    /// hole. The caller writes the inode afterwards.
    fn map_block(&self, disk: &mut impl Disk, inode: &mut Inode, index: u32, allocate: bool) -> Result<u32, FsError> {
        if index < DIRECT {
            return self.top(disk, inode, index as usize, allocate);
        }
        if index < DIRECT + POINTERS {
            let single = self.top(disk, inode, 12, allocate)?;
            return if single == 0 { Ok(0) } else { self.slot(disk, inode, single, index - DIRECT, allocate) };
        }
        if index < DIRECT + POINTERS + POINTERS * POINTERS {
            let rest = index - DIRECT - POINTERS;
            let double = self.top(disk, inode, 13, allocate)?;
            if double == 0 {
                return Ok(0);
            }
            let level = self.slot(disk, inode, double, rest / POINTERS, allocate)?;
            return if level == 0 { Ok(0) } else { self.slot(disk, inode, level, rest % POINTERS, allocate) };
        }
        Err(FsError::TooBig) // triple indirect: not written
    }

    /// Write `bytes` into `inode` at `offset`, allocating blocks as needed (a write past the end
    /// leaves a hole before it). Returns the count written: all of it, or less if the disk filled
    /// up after some bytes (`NoSpace` if none). Size and times are updated and the inode written.
    pub fn write_at(&self, disk: &mut impl Disk, inode: &mut Inode, offset: usize, bytes: &[u8]) -> Result<usize, FsError> {
        if !inode.is_file() {
            return Err(if inode.is_dir() { FsError::IsADirectory } else { FsError::Damaged });
        }
        let end = offset.checked_add(bytes.len()).filter(|&end| end <= u32::MAX as usize).ok_or(FsError::TooBig)?;
        let mut at = offset;
        let mut failure = None;
        let mut sector = [0u8; SECTOR_SIZE];
        while at < end {
            let block = match self.map_block(disk, inode, (at / BLOCK_SIZE) as u32, true) {
                Ok(block) => block,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            };
            let in_block = at % BLOCK_SIZE;
            let in_sector = in_block % SECTOR_SIZE;
            let count = (SECTOR_SIZE - in_sector).min(end - at);
            let lba = self.sector(block, in_block as u32)?;
            if count < SECTOR_SIZE {
                disk.read(lba, &mut sector)?;
            }
            sector[in_sector..in_sector + count].copy_from_slice(&bytes[at - offset..at - offset + count]);
            disk.write(lba, &sector)?;
            at += count;
        }
        let written = at - offset;
        if written > 0 {
            inode.size = inode.size.max(at as u32);
            let now = crate::rtc::now();
            (inode.mtime, inode.ctime) = (now, now);
        }
        self.write_inode(disk, inode)?; // also for blocks allocated before a failure
        match failure {
            Some(error) if written == 0 => Err(error),
            _ => Ok(written),
        }
    }

    /// Free every block of `inode` (data and indirect) and make it empty: size 0, no pointers.
    pub fn truncate(&self, disk: &mut impl Disk, inode: &mut Inode) -> Result<(), FsError> {
        for which in 0..DIRECT as usize {
            if inode.blocks[which] != 0 {
                self.free_block(disk, inode.blocks[which])?;
            }
        }
        if inode.blocks[12] != 0 {
            self.free_tree(disk, inode.blocks[12], 1)?;
        }
        if inode.blocks[13] != 0 {
            self.free_tree(disk, inode.blocks[13], 2)?;
        }
        if inode.blocks[14] != 0 {
            return Err(FsError::TooBig); // a triple-indirect block: never written here
        }
        inode.blocks = [0; 15];
        inode.sectors = 0;
        inode.size = 0;
        let now = crate::rtc::now();
        (inode.mtime, inode.ctime) = (now, now);
        self.write_inode(disk, inode)
    }

    /// Free the indirect block `block` and, `depth` levels down, every block it points to.
    fn free_tree(&self, disk: &mut impl Disk, block: u32, depth: u32) -> Result<(), FsError> {
        let mut sector = [0u8; SECTOR_SIZE];
        for half in 0..SECTORS_PER_BLOCK {
            disk.read(self.sector(block, half * SECTOR_SIZE as u32)?, &mut sector)?;
            for index in 0..SECTOR_SIZE / 4 {
                let pointer = u32_at(&sector, 4 * index);
                if pointer == 0 {
                    continue;
                }
                if depth > 1 {
                    self.free_tree(disk, pointer, depth - 1)?;
                } else {
                    self.free_block(disk, pointer)?;
                }
            }
        }
        self.free_block(disk, block)
    }

    /// Read block `index` of directory `dir` into `block`; its disk block number.
    fn dir_block(&self, disk: &mut impl Disk, dir: &mut Inode, index: u32, block: &mut [u8; BLOCK_SIZE]) -> Result<u32, FsError> {
        let number = self.map_block(disk, dir, index, false)?;
        if number == 0 {
            return Err(FsError::Damaged); // a directory has no holes
        }
        for half in 0..SECTORS_PER_BLOCK as usize {
            let sector: &mut [u8; SECTOR_SIZE] = (&mut block[half * SECTOR_SIZE..(half + 1) * SECTOR_SIZE]).try_into().unwrap();
            disk.read(number * SECTORS_PER_BLOCK + half as u32, sector)?;
        }
        Ok(number)
    }

    fn write_block(&self, disk: &mut impl Disk, number: u32, block: &[u8; BLOCK_SIZE]) -> Result<(), FsError> {
        for half in 0..SECTORS_PER_BLOCK as usize {
            let sector: &[u8; SECTOR_SIZE] = block[half * SECTOR_SIZE..(half + 1) * SECTOR_SIZE].try_into().unwrap();
            disk.write(self.sector(number, (half * SECTOR_SIZE) as u32)?, sector)?;
        }
        Ok(())
    }

    /// Add the entry `name` → `inode` (dirent type `kind`) to directory `dir`: into the slack of a
    /// record that has room (split off its end), or an empty record, else a new block at the
    /// directory's end. The caller checked the name is missing.
    fn add_entry(&self, disk: &mut impl Disk, dir: &mut Inode, name: &[u8], inode: u32, kind: u8) -> Result<(), FsError> {
        let need = record_need(name.len());
        let mut block: Box<[u8; BLOCK_SIZE]> = Box::new([0; BLOCK_SIZE]);
        let put = |block: &mut [u8; BLOCK_SIZE], at: usize, length: usize| {
            put_u32(&mut block[..], at, inode);
            put_u16(&mut block[..], at + 4, length as u16);
            block[at + 6] = name.len() as u8;
            block[at + 7] = kind;
            block[at + 8..at + 8 + name.len()].copy_from_slice(name);
        };
        let blocks = dir.size / BLOCK_SIZE as u32;
        for index in 0..blocks {
            let number = self.dir_block(disk, dir, index, &mut block)?;
            let mut at = 0;
            while at < BLOCK_SIZE {
                let (length, name_length) = record_at(&block[..], at)?;
                let used = if u32_at(&block[..], at) == 0 { 0 } else { record_need(name_length) };
                if length - used >= need {
                    if used == 0 {
                        put(&mut block, at, length); // an empty record: take it whole
                    } else {
                        put_u16(&mut block[..], at + 4, used as u16);
                        put(&mut block, at + used, length - used);
                    }
                    return self.write_block(disk, number, &block);
                }
                at += length;
            }
        }
        // No room: one more block, a single record spanning it.
        let number = self.map_block(disk, dir, blocks, true)?;
        block.fill(0);
        put(&mut block, 0, BLOCK_SIZE);
        self.write_block(disk, number, &block)?;
        dir.size += BLOCK_SIZE as u32;
        self.write_inode(disk, dir)
    }

    /// Remove the entry `name` from directory `dir`: merged into the record before it in its
    /// block, or, as the block's first record, its inode set to 0. The directory never shrinks.
    /// Returns the inode number the entry held.
    fn remove_entry(&self, disk: &mut impl Disk, dir: &mut Inode, name: &[u8]) -> Result<u32, FsError> {
        let mut block: Box<[u8; BLOCK_SIZE]> = Box::new([0; BLOCK_SIZE]);
        for index in 0..dir.size / BLOCK_SIZE as u32 {
            let number = self.dir_block(disk, dir, index, &mut block)?;
            let (mut at, mut before) = (0, None);
            while at < BLOCK_SIZE {
                let (length, name_length) = record_at(&block[..], at)?;
                let inode = u32_at(&block[..], at);
                if inode != 0 && &block[at + 8..at + 8 + name_length] == name {
                    match before {
                        Some(previous) => {
                            let merged = u16_at(&block[..], previous + 4) as usize + length;
                            put_u16(&mut block[..], previous + 4, merged as u16);
                        }
                        None => put_u32(&mut block[..], at, 0),
                    }
                    self.write_block(disk, number, &block)?;
                    return Ok(inode);
                }
                before = Some(at);
                at += length;
            }
        }
        Err(FsError::NotFound)
    }

    /// The parent directory of `path` (from `start` if relative) and the last component's name,
    /// for creating or removing it.
    fn parent_of<'p>(&self, disk: &mut impl Disk, start: u32, path: &'p str) -> Result<(Inode, &'p str), FsError> {
        let (parent, name) = split(path)?;
        let parent = self.lookup_from(&mut reader(disk), start, parent)?;
        if !parent.is_dir() {
            return Err(FsError::NotADirectory);
        }
        Ok((parent, name))
    }

    /// `open` with `O_CREAT`: the file `path` names, created empty (mode 0644) if missing. Returns
    /// it and whether it was created. `exclusive` (`O_EXCL`): `Exists` if it was there.
    pub fn create(&self, disk: &mut impl Disk, start: u32, path: &str, exclusive: bool) -> Result<(Inode, bool), FsError> {
        let (mut parent, name) = match self.parent_of(disk, start, path) {
            Ok(found) => found,
            // `open("/", O_CREAT)`, `open("dir/.", O_CREAT)`: the thing itself, if it exists.
            Err(FsError::Busy | FsError::Invalid) => {
                return if exclusive { Err(FsError::Exists) } else { Ok((self.lookup_from(&mut reader(disk), start, path)?, false)) };
            }
            Err(error) => return Err(error),
        };
        let existing = self.find(&mut reader(disk), &parent, name.as_bytes())?;
        if let Some(number) = existing {
            if exclusive {
                return Err(FsError::Exists);
            }
            let inode = self.read_inode(&mut reader(disk), number)?;
            if path.ends_with('/') && !inode.is_dir() {
                return Err(FsError::NotADirectory);
            }
            return Ok((inode, false));
        }
        if path.ends_with('/') {
            return Err(FsError::IsADirectory); // `O_CREAT` of `name/`: Linux says EISDIR
        }
        let number = self.alloc_inode(disk, self.group_of_inode(parent.number), false)?;
        let mut inode = self.new_inode(disk, number, TYPE_FILE | 0o644, 1)?;
        if let Err(error) = self.add_entry(disk, &mut parent, name.as_bytes(), number, KIND_FILE) {
            self.free_inode(disk, &mut inode)?;
            return Err(error);
        }
        self.touch(disk, &mut parent)?;
        Ok((inode, true))
    }

    /// Set a directory's mtime and ctime to now (an entry was added or removed) and write it.
    fn touch(&self, disk: &mut impl Disk, dir: &mut Inode) -> Result<(), FsError> {
        let now = crate::rtc::now();
        (dir.mtime, dir.ctime) = (now, now);
        self.write_inode(disk, dir)
    }

    /// Make the directory `path` (mode 0755): an inode, one block with `.` and `..`, an entry in
    /// the parent, whose link count grows by one (the new `..`).
    pub fn mkdir(&self, disk: &mut impl Disk, start: u32, path: &str) -> Result<Inode, FsError> {
        let (mut parent, name) = match self.parent_of(disk, start, path) {
            Err(FsError::Busy | FsError::Invalid) => return Err(FsError::Exists), // `/`, `.`, `..` exist
            other => other?,
        };
        if self.find(&mut reader(disk), &parent, name.as_bytes())?.is_some() {
            return Err(FsError::Exists);
        }
        if parent.links >= LINK_MAX {
            return Err(FsError::TooManyLinks);
        }
        let group = self.group_of_inode(parent.number);
        let number = self.alloc_inode(disk, group, true)?;
        let mut dir = self.new_inode(disk, number, TYPE_DIR | 0o755, 2)?;
        let block = match self.alloc_block(disk, group) {
            Ok(block) => block,
            Err(error) => {
                self.free_inode(disk, &mut dir)?;
                return Err(error);
            }
        };
        let mut bytes: Box<[u8; BLOCK_SIZE]> = Box::new([0; BLOCK_SIZE]);
        for (at, inode, length, name) in [(0, number, 12, &b"."[..]), (12, parent.number, BLOCK_SIZE - 12, &b".."[..])] {
            put_u32(&mut bytes[..], at, inode);
            put_u16(&mut bytes[..], at + 4, length as u16);
            bytes[at + 6] = name.len() as u8;
            bytes[at + 7] = KIND_DIR;
            bytes[at + 8..at + 8 + name.len()].copy_from_slice(name);
        }
        self.write_block(disk, block, &bytes)?;
        dir.blocks[0] = block;
        dir.sectors = SECTORS_PER_BLOCK;
        dir.size = BLOCK_SIZE as u32;
        self.write_inode(disk, &dir)?;
        if let Err(error) = self.add_entry(disk, &mut parent, name.as_bytes(), number, KIND_DIR) {
            self.truncate(disk, &mut dir)?;
            self.free_inode(disk, &mut dir)?;
            return Err(error);
        }
        parent.links += 1;
        self.touch(disk, &mut parent)?;
        Ok(dir)
    }

    /// Remove the empty directory `path`. `busy(inode)` says whether it is some process's cwd.
    pub fn rmdir(&self, disk: &mut impl Disk, start: u32, path: &str, busy: impl Fn(u32) -> bool) -> Result<(), FsError> {
        let (mut parent, name) = self.parent_of(disk, start, path)?;
        let number = self.find(&mut reader(disk), &parent, name.as_bytes())?.ok_or(FsError::NotFound)?;
        let mut dir = self.read_inode(&mut reader(disk), number)?;
        if !dir.is_dir() {
            return Err(FsError::NotADirectory);
        }
        let mut others = false;
        self.entries(&mut reader(disk), &dir, |entry| {
            others = !entry.is_dot();
            !others
        })?;
        if others {
            return Err(FsError::NotEmpty);
        }
        if number == ROOT || busy(number) {
            return Err(FsError::Busy);
        }
        self.remove_entry(disk, &mut parent, name.as_bytes())?;
        parent.links -= 1; // its `..`
        self.touch(disk, &mut parent)?;
        self.truncate(disk, &mut dir)?;
        self.free_inode(disk, &mut dir)
    }

    /// Remove the name `path` of a file; at 0 links the file goes, unless `open(inode)` says an fd
    /// still holds it: then [`Fs::release`] frees it at the last `close`.
    pub fn unlink(&self, disk: &mut impl Disk, start: u32, path: &str, open: impl Fn(u32) -> bool) -> Result<(), FsError> {
        let (mut parent, name) = match self.parent_of(disk, start, path) {
            Err(FsError::Busy | FsError::Invalid) => return Err(FsError::IsADirectory), // `/`, `.`, `..`
            other => other?,
        };
        let number = self.find(&mut reader(disk), &parent, name.as_bytes())?.ok_or(FsError::NotFound)?;
        let mut inode = self.read_inode(&mut reader(disk), number)?;
        if inode.is_dir() {
            return Err(FsError::IsADirectory);
        }
        if path.ends_with('/') {
            return Err(FsError::NotADirectory);
        }
        self.remove_entry(disk, &mut parent, name.as_bytes())?;
        self.touch(disk, &mut parent)?;
        inode.links = inode.links.saturating_sub(1);
        inode.ctime = crate::rtc::now();
        if inode.links == 0 && !open(number) {
            self.truncate(disk, &mut inode)?;
            return self.free_inode(disk, &mut inode);
        }
        self.write_inode(disk, &inode)
    }

    /// Free inode `number` if it has no links left and is not freed yet: after the last `close` of
    /// a file `unlink` removed while it was open.
    pub fn release(&self, disk: &mut impl Disk, number: u32) -> Result<(), FsError> {
        let mut inode = self.read_inode(&mut reader(disk), number)?;
        if inode.links != 0 || inode.dtime != 0 {
            return Ok(());
        }
        self.truncate(disk, &mut inode)?;
        self.free_inode(disk, &mut inode)
    }
}

/// The record at byte `at` of a directory block: (its length, its name's length); `Damaged` if it
/// breaks the rules (no room for the header, a length not a multiple of 4 or past the block, a
/// name longer than the record).
fn record_at(block: &[u8], at: usize) -> Result<(usize, usize), FsError> {
    if at + 8 > BLOCK_SIZE {
        return Err(FsError::Damaged); // no room for a dirent header
    }
    let length = u16_at(block, at + 4) as usize;
    let name_length = block[at + 6] as usize;
    if length < 8 || length % 4 != 0 || at + length > BLOCK_SIZE || name_length + 8 > length {
        return Err(FsError::Damaged);
    }
    Ok((length, name_length))
}

struct Pointers {
    lba: u32,
    sector: [u8; SECTOR_SIZE],
}

impl Pointers {
    const EMPTY: Pointers = Pointers { lba: u32::MAX, sector: [0; SECTOR_SIZE] };
}

/// A directory entry, borrowed from the block being walked.
pub struct Entry<'a> {
    pub inode: u32,
    /// The `filetype` byte: 1 file, 2 directory, 7 symlink, … (`getdents`' `d_type`).
    pub kind: u8,
    pub name: &'a [u8],
}

impl Entry<'_> {
    pub fn is_dot(&self) -> bool {
        self.name == b"." || self.name == b".."
    }
}

/// A file's inode, copied. From step 17 the disk changes, so a copy is only good while [`FS`] is
/// held: an fd keeps the inode number and reads the inode again at each use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inode {
    pub number: u32,
    /// Type (top 4 bits) and permissions.
    pub mode: u16,
    pub uid: u16,
    pub gid: u16,
    pub size: u32,
    pub links: u16,
    /// `i_blocks`: the space the file takes, in 512-byte units (data and indirect blocks).
    pub sectors: u32,
    pub atime: u32,
    pub mtime: u32,
    pub ctime: u32,
    /// When it was deleted (0: in use).
    pub dtime: u32,
    /// 12 direct blocks, then the single-, double- and triple-indirect block.
    pub blocks: [u32; 15],
}

const TYPE_MASK: u16 = 0xF000;
const TYPE_FILE: u16 = 0x8000;
const TYPE_DIR: u16 = 0x4000;
/// A character device's type bits (`S_IFCHR`): `fstat` of fd 0–2.
pub const TYPE_CHAR: u16 = 0x2000;

/// The longest `getdents` record: 11 header bytes, a 255-byte name and its NUL, padded to 4.
pub const DIRENT_MAX: usize = (11 + NAME_MAX + 1).next_multiple_of(4);
/// The size of `struct stat` ([`stat_bytes`]).
pub const STAT_SIZE: usize = 44;

/// `getdents`' `d_type` for ext2's file type byte: POSIX's `DT_*` values.
fn dirent_type(kind: u8) -> u8 {
    match kind {
        1 => 8,  // DT_REG
        2 => 4,  // DT_DIR
        3 => 2,  // DT_CHR
        4 => 6,  // DT_BLK
        5 => 1,  // DT_FIFO
        6 => 12, // DT_SOCK
        7 => 10, // DT_LNK
        _ => 0,  // DT_UNKNOWN
    }
}

/// One `getdents` record for `entry` into `out`: `d_ino` (4), `d_off` (4, `next`), `d_reclen` (2),
/// `d_type` (1), the name and a NUL, zeros to a multiple of 4. Returns its length.
pub fn dirent_record(entry: &Entry, next: u32, out: &mut [u8; DIRENT_MAX]) -> usize {
    let length = (11 + entry.name.len() + 1).next_multiple_of(4);
    out[..length].fill(0);
    out[0..4].copy_from_slice(&entry.inode.to_le_bytes());
    out[4..8].copy_from_slice(&next.to_le_bytes());
    out[8..10].copy_from_slice(&(length as u16).to_le_bytes());
    out[10] = dirent_type(entry.kind);
    out[11..11 + entry.name.len()].copy_from_slice(entry.name);
    length
}

/// `struct stat` for `inode`: eleven 32-bit values (`st_ino`, `st_mode`, `st_nlink`, `st_uid`,
/// `st_gid`, `st_size`, `st_blocks`, `st_blksize`, `st_atime`, `st_mtime`, `st_ctime`).
pub fn stat_bytes(inode: &Inode) -> [u8; STAT_SIZE] {
    let words = [inode.number, inode.mode as u32, inode.links as u32, inode.uid as u32, inode.gid as u32,
                 inode.size, inode.sectors, BLOCK_SIZE as u32, inode.atime, inode.mtime, inode.ctime];
    let mut bytes = [0u8; STAT_SIZE];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

impl Inode {
    pub fn is_file(&self) -> bool {
        self.mode & TYPE_MASK == TYPE_FILE
    }

    pub fn is_dir(&self) -> bool {
        self.mode & TYPE_MASK == TYPE_DIR
    }

    pub fn size(&self) -> usize {
        self.size as usize
    }

    /// Bytes from the disk ([`Fs::read_at`]), under [`FS`]. For a copy that cannot have changed
    /// (a program being loaded); an fd reads through [`read_file`].
    pub fn read_at(&self, offset: usize, buffer: &mut [u8]) -> Result<usize, FsError> {
        with_fs(|fs, disk| fs.read_at(&mut reader(disk), self, offset, buffer))
    }
}

#[derive(Clone, Copy)]
enum State {
    NoDisk,
    NotExt2(SuperError),
    Failed(FsError),
    Mounted(&'static Fs),
}

static STATE: SpinLock<State> = SpinLock::new(State::NoDisk);

/// Held for each whole file system operation (step 17): a task that finds it taken sleeps. Reads
/// take it too, so no one sees a half-written directory or bitmap. Never held across a return to
/// ring 3, and never taken with the process table's lock held.
static FS: SleepLock<()> = SleepLock::new(());

/// Find the disk and read its superblock and group descriptors. Once, after `heap::init`, with
/// interrupts off. Prints a warning if the disk holds no ext2 this kernel reads.
pub fn init() {
    let Some(sectors) = ata::init() else { return };
    let state = match mount(sectors) {
        Ok(fs) => State::Mounted(Box::leak(Box::new(fs))),
        Err(Ok(error)) => {
            crate::println!("ext2: {error}");
            State::NotExt2(error)
        }
        Err(Err(error)) => {
            crate::println!("ext2: {error}");
            State::Failed(error)
        }
    };
    *STATE.lock() = state;
}

fn mount(sectors: u32) -> Result<Fs, Result<SuperError, FsError>> {
    let mut bytes = [0u8; 1024];
    let (low, high) = bytes.split_at_mut(SECTOR_SIZE);
    ata::read(2, low.try_into().unwrap()).map_err(|error| Err(error.into()))?;
    ata::read(3, high.try_into().unwrap()).map_err(|error| Err(error.into()))?;
    let mut fs = Fs::parse_super(&bytes, sectors).map_err(Ok)?;
    fs.read_groups(&mut ata::read).map_err(Err)?;
    Ok(fs)
}

/// A copy of the state: no lock held while it is used.
fn state() -> State {
    without_interrupts(|| *STATE.lock())
}

/// The file system, if one is mounted.
pub fn mounted() -> Result<&'static Fs, FsError> {
    match state() {
        State::Mounted(fs) => Ok(fs),
        _ => Err(FsError::NotMounted),
    }
}

/// Run `action` on the mounted file system and the ATA disk with [`FS`] held.
fn with_fs<T>(action: impl FnOnce(&Fs, &mut Ata) -> Result<T, FsError>) -> Result<T, FsError> {
    let fs = mounted()?;
    let _held = FS.lock();
    action(fs, &mut Ata)
}

/// As [`with_fs`] for an operation that writes: the drive's cache is flushed after it, whether it
/// succeeded or not (a failure may have written some sectors).
fn changing<T>(action: impl FnOnce(&Fs, &mut Ata) -> Result<T, FsError>) -> Result<T, FsError> {
    with_fs(|fs, disk| {
        let result = action(fs, disk);
        disk.flush()?;
        result
    })
}

/// The inode `path` names ([`Fs::lookup`] on the disk).
pub fn lookup(path: &str) -> Result<Inode, FsError> {
    with_fs(|fs, disk| fs.lookup(&mut reader(disk), path))
}

/// The inode `path` names from the directory inode `start` ([`Fs::lookup_from`] on the disk).
pub fn lookup_from(start: u32, path: &str) -> Result<Inode, FsError> {
    with_fs(|fs, disk| fs.lookup_from(&mut reader(disk), start, path))
}

/// Inode `number`, read now.
pub fn inode(number: u32) -> Result<Inode, FsError> {
    with_fs(|fs, disk| fs.read_inode(&mut reader(disk), number))
}

/// Up to `buffer.len()` bytes of inode `number` from `offset` (an fd's `read`).
pub fn read_file(number: u32, offset: usize, buffer: &mut [u8]) -> Result<usize, FsError> {
    with_fs(|fs, disk| {
        let inode = fs.read_inode(&mut reader(disk), number)?;
        if inode.is_dir() {
            return Err(FsError::IsADirectory);
        }
        fs.read_at(&mut reader(disk), &inode, offset, buffer)
    })
}

/// Write `bytes` into inode `number` at `offset`, or at its end with `append`. Returns the count
/// and the offset after the last byte written.
pub fn write_file(number: u32, offset: usize, append: bool, bytes: &[u8]) -> Result<(usize, usize), FsError> {
    changing(|fs, disk| {
        let mut inode = fs.read_inode(&mut reader(disk), number)?;
        let at = if append { inode.size() } else { offset };
        let written = fs.write_at(disk, &mut inode, at, bytes)?;
        Ok((written, at + written))
    })
}

/// `getdents` records of directory inode `number` from `offset` ([`Fs::dirents_at`] on the disk).
pub fn dirents_at(number: u32, offset: u32, room: usize, emit: impl FnMut(&[u8])) -> Result<(usize, u32), FsError> {
    with_fs(|fs, disk| {
        let dir = fs.read_inode(&mut reader(disk), number)?;
        fs.dirents_at(&mut reader(disk), &dir, offset, room, emit)
    })
}

/// `open` with `O_CREAT` ([`Fs::create`]).
pub fn create(start: u32, path: &str, exclusive: bool) -> Result<(Inode, bool), FsError> {
    changing(|fs, disk| fs.create(disk, start, path, exclusive))
}

/// Empty inode `number` (`O_TRUNC`).
pub fn truncate(number: u32) -> Result<(), FsError> {
    changing(|fs, disk| {
        let mut inode = fs.read_inode(&mut reader(disk), number)?;
        if inode.size == 0 && inode.sectors == 0 {
            return Ok(());
        }
        fs.truncate(disk, &mut inode)
    })
}

/// [`Fs::mkdir`] on the disk.
pub fn mkdir(start: u32, path: &str) -> Result<Inode, FsError> {
    changing(|fs, disk| fs.mkdir(disk, start, path))
}

/// [`Fs::rmdir`] on the disk.
pub fn rmdir(start: u32, path: &str, busy: impl Fn(u32) -> bool) -> Result<(), FsError> {
    changing(|fs, disk| fs.rmdir(disk, start, path, busy))
}

/// [`Fs::unlink`] on the disk.
pub fn unlink(start: u32, path: &str, open: impl Fn(u32) -> bool) -> Result<(), FsError> {
    changing(|fs, disk| fs.unlink(disk, start, path, open))
}

/// [`Fs::release`] on the disk: after the last `close` of inode `number`.
pub fn release(number: u32) -> Result<(), FsError> {
    changing(|fs, disk| fs.release(disk, number))
}

/// The entries of `dir` without `.` and `..`, as (name, inode), for listings.
pub fn list(dir: &Inode) -> Result<Vec<(String, u32)>, FsError> {
    with_fs(|fs, disk| {
        let mut names = Vec::new();
        fs.entries(&mut reader(disk), dir, |entry| {
            if !entry.is_dot() {
                names.push((String::from_utf8_lossy(entry.name).into_owned(), entry.inode));
            }
            true
        })?;
        Ok(names)
    })
}

/// The boot line about the disk and its file system.
pub fn summary(out: &mut dyn fmt::Write) -> fmt::Result {
    let Some(sectors) = ata::sectors() else {
        return writeln!(out, "disk: none (boot with run.py to attach disk.img)");
    };
    // Two 512-byte sectors are one KiB: no product, so no overflow for a disk of 4 GiB or more.
    write!(out, "disk: ATA primary master, {sectors} sectors ({} KiB); ", sectors / 2)?;
    match state() {
        State::Mounted(fs) => write_fs(out, fs),
        State::NotExt2(error) => writeln!(out, "no file system: {error}"),
        State::Failed(error) => writeln!(out, "no file system: {error}"),
        State::NoDisk => writeln!(out, "no file system"),
    }
}

/// The free blocks and free inodes of the mounted file system.
pub fn free_counts() -> Result<(u32, u32), FsError> {
    with_fs(|fs, disk| fs.free_counts(&mut reader(disk)))
}

fn write_fs(out: &mut dyn fmt::Write, fs: &Fs) -> fmt::Result {
    match free_counts() {
        Ok((blocks, inodes)) => writeln!(out, "ext2: {BLOCK_SIZE}-byte blocks, {} inodes ({inodes} free), {} blocks ({blocks} free)",
                                         fs.inodes_count, fs.blocks_count),
        Err(error) => writeln!(out, "ext2: {error}"),
    }
}

/// The `disk` command: the boot line, how it is mounted, then every file and directory with its
/// inode number and size.
pub fn report(out: &mut dyn fmt::Write) -> fmt::Result {
    summary(out)?;
    if mounted().is_err() {
        return Ok(());
    }
    writeln!(out, "mounted at /: ext2, read-write")?;
    writeln!(out, "  inode      size  path")?;
    let root = match inode(ROOT) {
        Ok(root) => root,
        Err(error) => return writeln!(out, "  /: {error}"),
    };
    let mut path = String::from("/");
    tree(out, &root, &mut path, 0)
}

/// Deepest directory `report` descends into.
const TREE_DEPTH: usize = 8;

fn tree(out: &mut dyn fmt::Write, dir: &Inode, path: &mut String, depth: usize) -> fmt::Result {
    writeln!(out, "  {:>5}       dir  {path}", dir.number)?;
    let names = match list(dir) {
        Ok(names) => names,
        Err(error) => return writeln!(out, "  {path}: {error}"),
    };
    for (name, number) in names {
        let length = path.len();
        path.push_str(&name);
        match inode(number) {
            Ok(inode) if inode.is_dir() && depth < TREE_DEPTH => {
                path.push('/');
                tree(out, &inode, path, depth + 1)?;
            }
            Ok(inode) if inode.is_dir() => writeln!(out, "  {:>5}       dir  {path}/ (not shown: too deep)", inode.number)?,
            Ok(inode) => writeln!(out, "  {:>5}  {:>8}  {path}", inode.number, inode.size)?,
            Err(error) => writeln!(out, "  {number:>5}  {path}: {error}")?,
        }
        path.truncate(length);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------------------------------------------------------- an image in memory

    const IMAGE_BLOCKS: u32 = 64;
    const INODE_TABLE: u32 = 5;

    /// A small file system by hand: 64 blocks, 16 inodes, inode table at block 5. Only the parts
    /// the reader uses are filled in.
    fn fs() -> Fs {
        Fs { inodes_count: 16, blocks_count: IMAGE_BLOCKS, first_data_block: 1, blocks_per_group: 8192,
             inodes_per_group: 16, inode_size: 128, first_inode: 11, block_bitmaps: alloc::vec![3],
             inode_bitmaps: alloc::vec![4], inode_tables: alloc::vec![INODE_TABLE] }
    }

    fn image() -> Vec<u8> {
        alloc::vec![0u8; IMAGE_BLOCKS as usize * BLOCK_SIZE]
    }

    fn put_inode(image: &mut [u8], number: u32, mode: u16, size: u32, blocks: &[u32]) {
        let at = INODE_TABLE as usize * BLOCK_SIZE + (number as usize - 1) * 128;
        image[at..at + 2].copy_from_slice(&mode.to_le_bytes());
        image[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
        for (i, block) in blocks.iter().enumerate() {
            image[at + 40 + 4 * i..at + 44 + 4 * i].copy_from_slice(&block.to_le_bytes());
        }
    }

    fn put_u32(image: &mut [u8], block: u32, index: usize, value: u32) {
        let at = block as usize * BLOCK_SIZE + 4 * index;
        image[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// A dirent at byte `at` of block `block`.
    fn put_entry(image: &mut [u8], block: u32, at: usize, inode: u32, length: u16, name: &[u8]) {
        let at = block as usize * BLOCK_SIZE + at;
        image[at..at + 4].copy_from_slice(&inode.to_le_bytes());
        image[at + 4..at + 6].copy_from_slice(&length.to_le_bytes());
        image[at + 6] = name.len() as u8;
        image[at + 7] = 1;
        image[at + 8..at + 8 + name.len()].copy_from_slice(name);
    }

    fn reader(image: &[u8]) -> impl ReadSector + '_ {
        move |lba: u32, buffer: &mut [u8; SECTOR_SIZE]| {
            let at = lba as usize * SECTOR_SIZE;
            let sector = image.get(at..at + SECTOR_SIZE).ok_or(DiskError::OutOfRange)?;
            buffer.copy_from_slice(sector);
            Ok(())
        }
    }

    #[test_case]
    fn inodes_outside_the_table_are_damaged() {
        let image = image();
        let fs = fs();
        let mut read = reader(&image);
        assert_eq!(fs.read_inode(&mut read, 0).err(), Some(FsError::Damaged));
        assert_eq!(fs.read_inode(&mut read, 17).err(), Some(FsError::Damaged));
        assert!(fs.read_inode(&mut read, 16).is_ok());
    }

    #[test_case]
    fn read_at_follows_direct_and_indirect_pointers_and_holes() {
        let mut image = image();
        let fs = fs();
        // 14 blocks: 0-11 direct (block 5 of the file a hole), 12-13 through the indirect block 30.
        let mut direct = [0u32; 13];
        for (i, pointer) in direct.iter_mut().take(12).enumerate() {
            *pointer = 40 + i as u32;
        }
        direct[5] = 0;
        direct[12] = 30;
        put_inode(&mut image, 12, TYPE_FILE | 0o644, 14 * BLOCK_SIZE as u32 - 100, &direct);
        put_u32(&mut image, 30, 0, 60);
        put_u32(&mut image, 30, 1, 61);
        for block in (40..52).chain(60..62) {
            image[block * BLOCK_SIZE..(block + 1) * BLOCK_SIZE].fill(block as u8);
        }
        let mut read = reader(&image);
        let inode = fs.read_inode(&mut read, 12).unwrap();
        let mut buffer = [0u8; 3000];
        // Across blocks 4 (data), 5 (a hole), 6 (data).
        assert_eq!(fs.read_at(&mut read, &inode, 4 * 1024 + 1000, &mut buffer), Ok(3000));
        assert!(buffer[..24].iter().all(|&b| b == 44));
        assert!(buffer[24..24 + 1024].iter().all(|&b| b == 0), "a hole reads as zeros");
        assert!(buffer[24 + 1024..24 + 2048].iter().all(|&b| b == 46));
        // The indirect blocks, and the end of the file.
        assert_eq!(fs.read_at(&mut read, &inode, 12 * 1024, &mut buffer[..10]), Ok(10));
        assert!(buffer[..10].iter().all(|&b| b == 60));
        assert_eq!(fs.read_at(&mut read, &inode, 13 * 1024, &mut buffer), Ok(1024 - 100));
        assert!(buffer[..924].iter().all(|&b| b == 61));
        assert_eq!(fs.read_at(&mut read, &inode, 14 * 1024, &mut buffer), Ok(0), "past the end");
    }

    #[test_case]
    fn a_pointer_past_the_end_is_damaged() {
        let mut image = image();
        let fs = fs();
        put_inode(&mut image, 12, TYPE_FILE, 2048, &[40, IMAGE_BLOCKS + 3]);
        let mut read = reader(&image);
        let inode = fs.read_inode(&mut read, 12).unwrap();
        let mut buffer = [0u8; 16];
        assert_eq!(fs.read_at(&mut read, &inode, 0, &mut buffer), Ok(16));
        assert_eq!(fs.read_at(&mut read, &inode, 1024, &mut buffer), Err(FsError::Damaged));
    }

    #[test_case]
    fn a_file_of_4_gib_is_too_big() {
        let mut image = image();
        let fs = fs();
        put_inode(&mut image, 12, TYPE_FILE, 0, &[]);
        let at = INODE_TABLE as usize * BLOCK_SIZE + 11 * 128 + 108;
        image[at] = 1; // i_size_high
        assert_eq!(fs.read_inode(&mut reader(&image), 12).err(), Some(FsError::TooBig));
    }

    #[test_case]
    fn broken_dirents_are_damaged() {
        let fs = fs();
        for (length, name_length) in [(0u16, 1usize), (6, 1), (1028, 1), (12, 5)] {
            let mut image = image();
            put_inode(&mut image, 2, TYPE_DIR | 0o755, 1024, &[20]);
            put_entry(&mut image, 20, 0, 2, length, &b"abcde"[..name_length]);
            let mut read = reader(&image);
            let root = fs.read_inode(&mut read, 2).unwrap();
            assert_eq!(fs.entries(&mut read, &root, |_| true), Err(FsError::Damaged), "length {length}, name {name_length}");
        }
        // Records that pass every check but end at byte 1020: 4 bytes left, no room for a header.
        let mut image = image();
        put_inode(&mut image, 2, TYPE_DIR | 0o755, 1024, &[20]);
        put_entry(&mut image, 20, 0, 2, 1008, b".");
        put_entry(&mut image, 20, 1008, 2, 12, b"..");
        let mut read = reader(&image);
        let root = fs.read_inode(&mut read, 2).unwrap();
        assert_eq!(fs.entries(&mut read, &root, |_| true), Err(FsError::Damaged), "ends at 1020");
    }

    #[test_case]
    fn two_groups_have_two_inode_tables() {
        // 64 blocks in groups of 32 (blocks 1-32, 33-63), 8 inodes each; tables at blocks 5 and 40.
        let mut bytes = good_super();
        bytes[0..4].copy_from_slice(&16u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&IMAGE_BLOCKS.to_le_bytes());
        bytes[32..36].copy_from_slice(&32u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&8u32.to_le_bytes());
        let mut fs = Fs::parse_super(&bytes, IMAGE_BLOCKS * 2).unwrap();
        assert_eq!(fs.groups(), 2);
        let mut image = image();
        for (index, value) in [(0, 3), (1, 4), (2, INODE_TABLE), (8, 35), (9, 36), (10, 40)] {
            put_u32(&mut image, 2, index, value); // group 0 at byte 0, group 1 at 32: bitmaps, table
        }
        put_inode(&mut image, 3, TYPE_FILE, 7, &[]); // group 0, index 2
        let at = 40 * BLOCK_SIZE + 128; // inode 10: group 1, index 1
        image[at..at + 2].copy_from_slice(&TYPE_FILE.to_le_bytes());
        image[at + 4..at + 8].copy_from_slice(&99u32.to_le_bytes());
        let mut read = reader(&image);
        fs.read_groups(&mut read).unwrap();
        assert_eq!(fs.inode_tables, [INODE_TABLE, 40]);
        assert_eq!(fs.read_inode(&mut read, 3).map(|i| i.size), Ok(7));
        assert_eq!(fs.read_inode(&mut read, 10).map(|i| i.size), Ok(99));
        assert_eq!(fs.read_inode(&mut read, 17).err(), Some(FsError::Damaged), "past the inodes");
    }

    #[test_case]
    fn double_indirect_reads_each_pointer_sector_once() {
        // 12 + 256 + 2 blocks: the last two through the double-indirect block 30 -> 31 -> 50, 51.
        let mut image = image();
        let fs = fs();
        let mut pointers = [0u32; 14];
        pointers[13] = 30;
        put_inode(&mut image, 12, TYPE_FILE, (DIRECT + POINTERS + 2) * BLOCK_SIZE as u32, &pointers);
        put_u32(&mut image, 30, 0, 31);
        put_u32(&mut image, 31, 0, 50);
        put_u32(&mut image, 31, 1, 51);
        let reads = core::cell::Cell::new(0);
        let mut read = |lba: u32, buffer: &mut [u8; SECTOR_SIZE]| {
            reads.set(reads.get() + 1);
            reader(&image)(lba, buffer)
        };
        let inode = fs.read_inode(&mut read, 12).unwrap();
        reads.set(0);
        let mut buffer = [0u8; 2048];
        let offset = ((DIRECT + POINTERS) * BLOCK_SIZE as u32) as usize;
        assert_eq!(fs.read_at(&mut read, &inode, offset, &mut buffer), Ok(2048));
        assert_eq!(reads.get(), 4 + 2, "4 data sectors, the top pointer sector and one below it");
    }

    #[test_case]
    fn lookup_walks_the_tree() {
        let mut image = image();
        let fs = fs();
        put_inode(&mut image, 2, TYPE_DIR | 0o755, 1024, &[20]);
        put_inode(&mut image, 12, TYPE_DIR | 0o755, 1024, &[21]);
        put_inode(&mut image, 13, TYPE_FILE | 0o644, 3, &[22]);
        put_entry(&mut image, 20, 0, 2, 12, b".");
        put_entry(&mut image, 20, 12, 2, 12, b"..");
        put_entry(&mut image, 20, 24, 0, 12, b"gone"); // inode 0: skipped
        put_entry(&mut image, 20, 36, 12, 1024 - 36, b"dir");
        put_entry(&mut image, 21, 0, 12, 12, b".");
        put_entry(&mut image, 21, 12, 2, 12, b"..");
        put_entry(&mut image, 21, 24, 13, 1024 - 24, b"f");
        let mut read = reader(&image);
        assert_eq!(fs.lookup(&mut read, "/dir/f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup(&mut read, "//dir///f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup(&mut read, "dir/f").map(|i| i.number), Ok(13), "relative: from /");
        assert_eq!(fs.lookup(&mut read, "/dir/../dir/./f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup(&mut read, "/dir/").map(|i| i.number), Ok(12));
        assert_eq!(fs.lookup(&mut read, "/").map(|i| i.number), Ok(2));
        assert_eq!(fs.lookup(&mut read, "/gone").err(), Some(FsError::NotFound));
        assert_eq!(fs.lookup(&mut read, "/dir/f/").err(), Some(FsError::NotADirectory));
        assert_eq!(fs.lookup(&mut read, "/dir/f/x").err(), Some(FsError::NotADirectory));
        assert_eq!(fs.lookup(&mut read, "").err(), Some(FsError::NotFound));
        let long = [b'a'; PATH_MAX + 1];
        assert_eq!(fs.lookup(&mut read, core::str::from_utf8(&long).unwrap()).err(), Some(FsError::NameTooLong));
        // From a start directory (the cwd).
        assert_eq!(fs.lookup_from(&mut read, 12, "f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup_from(&mut read, 12, "./f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup_from(&mut read, 12, "..").map(|i| i.number), Ok(2));
        assert_eq!(fs.lookup_from(&mut read, 12, "../dir/f").map(|i| i.number), Ok(13));
        assert_eq!(fs.lookup_from(&mut read, 12, "/dir").map(|i| i.number), Ok(12), "absolute: from /");
        assert_eq!(fs.lookup_from(&mut read, 12, "dir").err(), Some(FsError::NotFound), "not in /dir");
        assert_eq!(fs.lookup_from(&mut read, 12, "f/x").err(), Some(FsError::NotADirectory));
        assert_eq!(fs.lookup_from(&mut read, 13, "x").err(), Some(FsError::NotADirectory), "start is a file");
    }

    /// `/` of [`lookup_walks_the_tree`]: `.` 0-11, `..` 12-23, inode 0 at 24-35, `dir` 36-1023.
    fn small_root() -> Vec<u8> {
        let mut image = image();
        put_inode(&mut image, 2, TYPE_DIR | 0o755, 1024, &[20]);
        put_inode(&mut image, 12, TYPE_DIR | 0o755, 1024, &[21]);
        put_entry(&mut image, 20, 0, 2, 12, b".");
        put_entry(&mut image, 20, 12, 2, 12, b"..");
        put_entry(&mut image, 20, 24, 0, 12, b"gone");
        put_entry(&mut image, 20, 36, 12, 1024 - 36, b"dir");
        image[20 * BLOCK_SIZE + 36 + 7] = 2; // dir's file type
        image
    }

    #[test_case]
    fn entries_from_starts_at_a_record() {
        let image = small_root();
        let fs = fs();
        let root = fs.read_inode(&mut reader(&image), 2).unwrap();
        let visited = |offset| {
            let mut seen = Vec::new();
            fs.entries_from(&mut reader(&image), &root, offset, |entry, next| {
                seen.push((String::from_utf8_lossy(entry.name).into_owned(), next));
                true
            }).map(|()| seen)
        };
        let names = |list: Vec<(String, u32)>| list.into_iter().map(|(name, next)| alloc::format!("{name}:{next}")).collect::<Vec<_>>();
        assert_eq!(visited(0).map(names), Ok(alloc::vec![".:12".into(), "..:24".into(), "dir:1024".into()]));
        assert_eq!(visited(12).map(names), Ok(alloc::vec!["..:24".into(), "dir:1024".into()]));
        assert_eq!(visited(24).map(names), Ok(alloc::vec!["dir:1024".into()]), "from the inode 0 record");
        assert_eq!(visited(1024).map(names), Ok(Vec::new()), "at the size: the end");
        assert_eq!(visited(6).map(names), Ok(alloc::vec!["..:24".into(), "dir:1024".into()]), "inside a record: from the next");
        assert_eq!(visited(1025).err(), Some(FsError::BadOffset), "past the size");
    }

    #[test_case]
    fn dirents_are_records_that_fit() {
        let image = small_root();
        let fs = fs();
        let mut read = reader(&image);
        let root = fs.read_inode(&mut read, 2).unwrap();
        let mut bytes = Vec::new();
        assert_eq!(fs.dirents_at(&mut read, &root, 0, 4096, |record| bytes.extend_from_slice(record)), Ok((48, 1024)));
        // `.`: inode 2, d_off 12, 16 bytes, DT_REG from this test image's file type 1, ".\0" and zeros.
        assert_eq!(&bytes[..16], &[2, 0, 0, 0, 12, 0, 0, 0, 16, 0, 8, b'.', 0, 0, 0, 0]);
        assert_eq!(&bytes[32..36], &12u32.to_le_bytes(), "dir's inode");
        assert_eq!(bytes[32 + 10], 4, "dir: DT_DIR");
        assert_eq!(&bytes[32 + 11..32 + 15], b"dir\0");
        // Room for one record: one, and the offset to go on from.
        let mut count = 0;
        assert_eq!(fs.dirents_at(&mut read, &root, 0, 20, |_| count += 1), Ok((16, 12)));
        assert_eq!(count, 1);
        assert_eq!(fs.dirents_at(&mut read, &root, 0, 15, |_| ()), Err(FsError::TooSmall), "not even one");
        assert_eq!(fs.dirents_at(&mut read, &root, 1024, 15, |_| ()), Ok((0, 1024)), "at the end: 0");
    }

    #[test_case]
    fn stat_bytes_are_eleven_words() {
        let mut image = image();
        let fs = fs();
        put_inode(&mut image, 12, TYPE_FILE | 0o644, 3000, &[40, 41, 42]);
        let at = INODE_TABLE as usize * BLOCK_SIZE + 11 * 128;
        image[at + 28..at + 32].copy_from_slice(&6u32.to_le_bytes()); // i_blocks
        image[at + 26] = 1; // links
        let inode = fs.read_inode(&mut reader(&image), 12).unwrap();
        let bytes = stat_bytes(&inode);
        let word = |index: usize| u32::from_le_bytes(bytes[4 * index..4 * index + 4].try_into().unwrap());
        assert_eq!((word(0), word(1), word(2), word(5), word(6), word(7)), (12, 0x81A4, 1, 3000, 6, 1024));
    }

    // ---------------------------------------------------------------- writing (step 17)

    /// An image the tests write to: sectors in a `Vec`.
    struct Memory(Vec<u8>);

    impl Disk for Memory {
        fn read(&mut self, lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {
            let at = lba as usize * SECTOR_SIZE;
            buffer.copy_from_slice(self.0.get(at..at + SECTOR_SIZE).ok_or(DiskError::OutOfRange)?);
            Ok(())
        }

        fn write(&mut self, lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), DiskError> {
            let at = lba as usize * SECTOR_SIZE;
            self.0.get_mut(at..at + SECTOR_SIZE).ok_or(DiskError::OutOfRange)?.copy_from_slice(buffer);
            Ok(())
        }
    }

    const FREE_BLOCKS: u32 = IMAGE_BLOCKS - 1 - 7; // blocks 1-7 used: super, groups, bitmaps, table, root
    const FREE_INODES: u32 = 16 - 10; // inodes 1-10 reserved (2 is /)

    /// A whole small ext2 for [`fs`]: superblock counts, one group descriptor, both bitmaps, the
    /// inode table (blocks 5-6), and `/` in block 7 with `.` and `..`.
    fn formatted() -> Memory {
        let mut image = image();
        let at = |block: u32, byte: usize| block as usize * BLOCK_SIZE + byte;
        image[at(1, 12)..at(1, 16)].copy_from_slice(&FREE_BLOCKS.to_le_bytes());
        image[at(1, 16)..at(1, 20)].copy_from_slice(&FREE_INODES.to_le_bytes());
        for (field, value) in [(0, 3u32), (4, 4), (8, INODE_TABLE)] {
            image[at(2, field)..at(2, field + 4)].copy_from_slice(&value.to_le_bytes());
        }
        for (field, value) in [(12, FREE_BLOCKS as u16), (14, FREE_INODES as u16), (16, 1)] {
            image[at(2, field)..at(2, field + 2)].copy_from_slice(&value.to_le_bytes());
        }
        image[at(3, 0)] = 0x7F; // blocks 1-7: bits 0-6
        image[at(4, 0)] = 0xFF; // inodes 1-8
        image[at(4, 1)] = 0x03; // inodes 9-10
        put_inode(&mut image, 2, TYPE_DIR | 0o755, 1024, &[7]);
        let root = at(INODE_TABLE, 128);
        image[root + 26] = 2; // links
        image[root + 28] = 2; // i_blocks
        put_entry(&mut image, 7, 0, 2, 12, b".");
        put_entry(&mut image, 7, 12, 2, 1012, b"..");
        Memory(image)
    }

    /// (free blocks, free inodes) in the superblock, the same in the group, and the group's directories.
    fn counts(disk: &Memory) -> (u32, u32, u16, u16, u16) {
        let word = |at: usize| u32::from_le_bytes(disk.0[at..at + 4].try_into().unwrap());
        let half = |at: usize| u16::from_le_bytes(disk.0[at..at + 2].try_into().unwrap());
        (word(1024 + 12), word(1024 + 16), half(2048 + 12), half(2048 + 14), half(2048 + 16))
    }

    const START: (u32, u32, u16, u16, u16) = (FREE_BLOCKS, FREE_INODES, FREE_BLOCKS as u16, FREE_INODES as u16, 1);

    fn names(fs: &Fs, disk: &mut Memory, path: &str) -> Vec<String> {
        let dir = fs.lookup(&mut super::reader(disk), path).unwrap();
        let mut names = Vec::new();
        fs.entries(&mut super::reader(disk), &dir, |entry| {
            names.push(String::from_utf8_lossy(entry.name).into_owned());
            true
        }).unwrap();
        names
    }

    #[test_case]
    fn split_gives_the_parent_and_the_name() {
        assert_eq!(split("a"), Ok((".", "a")));
        assert_eq!(split("/a"), Ok(("/", "a")));
        assert_eq!(split("/a/b/"), Ok(("/a", "b")));
        assert_eq!(split("a//b"), Ok(("a/", "b")));
        assert_eq!(split("/"), Err(FsError::Busy));
        assert_eq!(split("a/.."), Err(FsError::Invalid));
        assert_eq!(split(""), Err(FsError::NotFound));
    }

    #[test_case]
    fn blocks_and_inodes_are_taken_and_given_back() {
        let fs = fs();
        let mut disk = formatted();
        assert_eq!(counts(&disk), START);
        let block = fs.alloc_block(&mut disk, 0).unwrap();
        assert_eq!(block, 8, "the first free block");
        assert_eq!(disk.0[3 * BLOCK_SIZE], 0xFF, "its bit");
        assert_eq!(counts(&disk).0, FREE_BLOCKS - 1);
        let number = fs.alloc_inode(&mut disk, 0, true).unwrap();
        assert_eq!(number, 11, "s_first_ino: 1-10 are reserved");
        assert_eq!(counts(&disk), (FREE_BLOCKS - 1, FREE_INODES - 1, FREE_BLOCKS as u16 - 1, FREE_INODES as u16 - 1, 2));
        fs.free_block(&mut disk, block).unwrap();
        assert_eq!(fs.free_block(&mut disk, block), Err(FsError::Damaged), "freed twice");
        let mut inode = fs.new_inode(&mut disk, number, TYPE_DIR | 0o755, 2).unwrap();
        fs.free_inode(&mut disk, &mut inode).unwrap();
        assert_eq!(counts(&disk), START);
        assert!(fs.read_inode(&mut super::reader(&mut disk), number).unwrap().dtime != 0, "i_dtime set");
    }

    #[test_case]
    fn write_at_fills_holes_and_indirect_blocks() {
        let fs = fs();
        let mut disk = formatted();
        let (mut file, created) = fs.create(&mut disk, ROOT, "/f", false).unwrap();
        assert!(created);
        assert_eq!(fs.create(&mut disk, ROOT, "/f", true).err(), Some(FsError::Exists), "O_EXCL");
        assert_eq!(fs.create(&mut disk, ROOT, "f", false).map(|(inode, created)| (inode.number, created)), Ok((file.number, false)));
        let single = 12 * BLOCK_SIZE;
        let double = (12 + 256) * BLOCK_SIZE;
        assert_eq!(fs.write_at(&mut disk, &mut file, 0, b"abc"), Ok(3));
        assert_eq!(fs.write_at(&mut disk, &mut file, single + 1020, b"across"), Ok(6), "over a block boundary");
        assert_eq!(fs.write_at(&mut disk, &mut file, double, b"deep"), Ok(4));
        // Blocks: 1 direct, the single-indirect block and 2 data, the double-indirect top, one level, 1 data.
        assert_eq!(file.sectors, 7 * 2);
        assert_eq!(file.size(), double + 4);
        let file = fs.read_inode(&mut super::reader(&mut disk), file.number).unwrap();
        let mut bytes = [0xAAu8; 8];
        assert_eq!(fs.read_at(&mut super::reader(&mut disk), &file, 0, &mut bytes), Ok(8));
        assert_eq!(&bytes, b"abc\0\0\0\0\0", "zeros after the data: a new block is zero-filled");
        assert_eq!(fs.read_at(&mut super::reader(&mut disk), &file, single + 1020, &mut bytes[..6]), Ok(6));
        assert_eq!(&bytes[..6], b"across");
        assert_eq!(fs.read_at(&mut super::reader(&mut disk), &file, 5 * BLOCK_SIZE, &mut bytes), Ok(8));
        assert_eq!(bytes, [0; 8], "a hole");
        assert_eq!(fs.read_at(&mut super::reader(&mut disk), &file, double, &mut bytes), Ok(4));
        assert_eq!(&bytes[..4], b"deep");
        let mut file = file;
        fs.truncate(&mut disk, &mut file).unwrap();
        assert_eq!((file.size, file.sectors, file.blocks), (0, 0, [0; 15]));
        assert_eq!(counts(&disk).0, FREE_BLOCKS, "every block back");
        fs.unlink(&mut disk, ROOT, "/f", |_| false).unwrap();
        assert_eq!(counts(&disk), START);
        assert_eq!(names(&fs, &mut disk, "/"), [".", ".."]);
    }

    #[test_case]
    fn a_full_disk_gives_a_short_write_then_no_space() {
        let fs = fs();
        let mut disk = formatted();
        let (mut file, _) = fs.create(&mut disk, ROOT, "/big", false).unwrap();
        let bytes = alloc::vec![7u8; 64 * BLOCK_SIZE];
        // 56 free blocks: 12 direct, the single-indirect block, 43 more data blocks.
        assert_eq!(fs.write_at(&mut disk, &mut file, 0, &bytes), Ok(55 * BLOCK_SIZE));
        assert_eq!(counts(&disk).0, 0);
        let end = file.size();
        assert_eq!(fs.write_at(&mut disk, &mut file, end, b"x"), Err(FsError::NoSpace));
        assert_eq!(fs.mkdir(&mut disk, ROOT, "/d").err(), Some(FsError::NoSpace));
        assert_eq!(counts(&disk).1, FREE_INODES - 1, "mkdir gave its inode back");
        fs.unlink(&mut disk, ROOT, "big", |_| false).unwrap();
        assert_eq!(counts(&disk), START);
    }

    #[test_case]
    fn entries_split_records_merge_back_and_add_blocks() {
        let fs = fs();
        let mut disk = formatted();
        // 255-byte names: 264-byte records. After `..` (12 used of 1012), three fit in block 0.
        let long = |letter: u8| String::from_utf8(alloc::vec![letter; 255]).unwrap();
        for letter in [b'a', b'b', b'c', b'd'] {
            fs.create(&mut disk, ROOT, &long(letter), false).unwrap();
        }
        let root = fs.read_inode(&mut super::reader(&mut disk), ROOT).unwrap();
        assert_eq!(root.size, 2048, "the fourth went to a new block");
        assert_eq!(root.sectors, 4);
        let listed = names(&fs, &mut disk, "/");
        assert_eq!(listed.len(), 6);
        assert_eq!((listed[2].as_bytes()[0], listed[5].as_bytes()[0]), (b'a', b'd'));
        // `b`: merged into `a`'s record. `d`: the first of block 1, its inode set to 0.
        fs.unlink(&mut disk, ROOT, &long(b'b'), |_| false).unwrap();
        fs.unlink(&mut disk, ROOT, &long(b'd'), |_| false).unwrap();
        let listed = names(&fs, &mut disk, "/");
        assert_eq!(listed.iter().map(|name| name.as_bytes()[0]).collect::<Vec<_>>(), [b'.', b'.', b'a', b'c']);
        // A new name goes into the slack `b` left, not a new block.
        fs.create(&mut disk, ROOT, "e", false).unwrap();
        assert_eq!(fs.read_inode(&mut super::reader(&mut disk), ROOT).unwrap().size, 2048);
        assert_eq!(names(&fs, &mut disk, "/")[3], "e");
        for name in [long(b'a'), long(b'c'), "e".into()] {
            fs.unlink(&mut disk, ROOT, &name, |_| false).unwrap();
        }
        assert_eq!(counts(&disk), (FREE_BLOCKS - 1, FREE_INODES, FREE_BLOCKS as u16 - 1, FREE_INODES as u16, 1),
                   "the directory keeps its second block");
    }

    #[test_case]
    fn mkdir_and_rmdir_keep_links_and_counts() {
        let fs = fs();
        let mut disk = formatted();
        let dir = fs.mkdir(&mut disk, ROOT, "/d/").unwrap();
        assert_eq!((dir.links, dir.size), (2, 1024));
        assert_eq!(fs.read_inode(&mut super::reader(&mut disk), ROOT).unwrap().links, 3, "the new `..`");
        assert_eq!(counts(&disk).4, 2, "directories in the group");
        assert_eq!(fs.lookup(&mut super::reader(&mut disk), "/d/..").map(|inode| inode.number), Ok(ROOT));
        assert_eq!(fs.lookup(&mut super::reader(&mut disk), "/d/.").map(|inode| inode.number), Ok(dir.number));
        assert_eq!(fs.mkdir(&mut disk, ROOT, "/d").err(), Some(FsError::Exists));
        assert_eq!(fs.mkdir(&mut disk, ROOT, "/").err(), Some(FsError::Exists));
        assert_eq!(fs.mkdir(&mut disk, ROOT, "/nosuch/d").err(), Some(FsError::NotFound));
        fs.create(&mut disk, dir.number, "x", false).unwrap();
        assert_eq!(fs.create(&mut disk, ROOT, "/d/x/y", false).err(), Some(FsError::NotADirectory));
        assert_eq!(fs.rmdir(&mut disk, ROOT, "/d", |_| false), Err(FsError::NotEmpty));
        assert_eq!(fs.unlink(&mut disk, ROOT, "/d", |_| false), Err(FsError::IsADirectory));
        assert_eq!(fs.rmdir(&mut disk, ROOT, "/d/x", |_| false), Err(FsError::NotADirectory));
        fs.unlink(&mut disk, dir.number, "x", |_| false).unwrap();
        assert_eq!(fs.rmdir(&mut disk, ROOT, "/d", |number| number == dir.number), Err(FsError::Busy), "someone's cwd");
        assert_eq!(fs.rmdir(&mut disk, ROOT, "/", |_| false), Err(FsError::Busy));
        assert_eq!(fs.rmdir(&mut disk, ROOT, "/d/.", |_| false), Err(FsError::Invalid));
        fs.rmdir(&mut disk, ROOT, "d", |_| false).unwrap();
        assert_eq!(fs.read_inode(&mut super::reader(&mut disk), ROOT).unwrap().links, 2);
        assert_eq!(counts(&disk), START);
    }

    #[test_case]
    fn an_open_file_is_freed_at_its_release() {
        let fs = fs();
        let mut disk = formatted();
        let (mut file, _) = fs.create(&mut disk, ROOT, "/f", false).unwrap();
        fs.write_at(&mut disk, &mut file, 0, b"still here").unwrap();
        fs.unlink(&mut disk, ROOT, "/f", |number| number == file.number).unwrap();
        assert_eq!(fs.lookup(&mut super::reader(&mut disk), "/f").err(), Some(FsError::NotFound), "the name is gone");
        let kept = fs.read_inode(&mut super::reader(&mut disk), file.number).unwrap();
        assert_eq!((kept.links, kept.size), (0, 10), "the file is not");
        let mut bytes = [0u8; 10];
        assert_eq!(fs.read_at(&mut super::reader(&mut disk), &kept, 0, &mut bytes), Ok(10));
        assert_eq!(counts(&disk).1, FREE_INODES - 1);
        fs.release(&mut disk, file.number).unwrap();
        assert_eq!(counts(&disk), START);
        fs.release(&mut disk, file.number).unwrap(); // freed already: nothing
        assert_eq!(counts(&disk), START);
    }

    // ---------------------------------------------------------------- the superblock

    fn good_super() -> [u8; 1024] {
        let mut bytes = [0u8; 1024];
        let mut put = |at: usize, value: u32| bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0, 328); // inodes
        put(4, 2624); // blocks
        put(20, 1); // first data block
        put(32, 8192); // blocks per group
        put(40, 328); // inodes per group
        put(76, 1); // revision
        put(96, INCOMPAT_FILETYPE);
        bytes[56..58].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[88..90].copy_from_slice(&128u16.to_le_bytes());
        bytes
    }

    #[test_case]
    fn the_superblock_is_checked() {
        let disk = 2624 * 2;
        let fs = Fs::parse_super(&good_super(), disk).unwrap();
        assert_eq!((fs.inodes_count, fs.blocks_count, fs.groups()), (328, 2624, 1));
        let refused = |change: &dyn Fn(&mut [u8; 1024])| {
            let mut bytes = good_super();
            change(&mut bytes);
            Fs::parse_super(&bytes, disk).err()
        };
        assert_eq!(refused(&|b| b[56] = 0), Some(SuperError::BadMagic(0xEF00)));
        assert_eq!(refused(&|b| b[76] = 0), Some(SuperError::Revision(0)));
        assert_eq!(refused(&|b| b[24] = 1), Some(SuperError::BlockSize(2048)));
        assert_eq!(refused(&|b| b[32..36].fill(0)), Some(SuperError::EmptyGroups));
        assert_eq!(refused(&|b| b[40..44].fill(0xFF)), Some(SuperError::GroupTooBig), "inodes x size overflows");
        assert_eq!(refused(&|b| b[20..24].fill(0xFF)), Some(SuperError::FirstDataBlock(u32::MAX)));
        assert_eq!(refused(&|b| b[20..24].fill(0)), Some(SuperError::FirstDataBlock(0)));
        assert_eq!(refused(&|b| b[4..8].copy_from_slice(&2u32.to_le_bytes())), Some(SuperError::PastTheDisk), "no room past the group table");
        assert_eq!(refused(&|b| b[96] |= 0x40), Some(SuperError::Features(0x40)), "extents");
        assert_eq!(refused(&|b| b[88] = 100), Some(SuperError::InodeSize(100)));
        assert_eq!(Fs::parse_super(&good_super(), disk - 1).err(), Some(SuperError::PastTheDisk));
    }

    // ---------------------------------------------------------------- the real disk

    #[test_case]
    fn the_tree_is_on_the_disk() {
        let hello = lookup("/bin/hello").unwrap();
        assert!(hello.is_file());
        let mut magic = [0u8; 4];
        hello.read_at(0, &mut magic).unwrap();
        assert_eq!(&magic, b"\x7fELF");
        let text = lookup("/hello.txt").unwrap();
        let mut start = [0u8; 20];
        assert_eq!(text.read_at(0, &mut start), Ok(20));
        assert_eq!(&start, b"Hello from the disk.");
        assert!(lookup("/bin").unwrap().is_dir());
        assert_eq!(lookup("/nosuch").err(), Some(FsError::NotFound));
        assert_eq!(lookup("/hello.txt/x").err(), Some(FsError::NotADirectory));
        assert_eq!(lookup("/hello.txt/").err(), Some(FsError::NotADirectory));
        assert_eq!(lookup("/bin/../hello.txt").map(|i| i.number), Ok(text.number));
        assert_eq!(lookup("//bin///hello").map(|i| i.number), Ok(hello.number));
        assert!(lookup("/bin/").is_ok());
        let root: Vec<String> = list(&lookup("/").unwrap()).unwrap().into_iter().map(|(name, _)| name).collect();
        assert_eq!(root, ["lost+found", "bin", "hello.txt", "test"]);
    }

    #[test_case]
    fn bin_holds_every_program_and_dot_entries() {
        let names: Vec<String> = list(&lookup("/bin").unwrap()).unwrap().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh", "stat", "fstest",
                           "mkdir", "rm", "rmdir", "touch", "cp", "put", "wtest"]);
        let fs = mounted().unwrap();
        let mut dots = Vec::new();
        fs.entries(&mut ata::read, &lookup("/").unwrap(), |entry| {
            if entry.is_dot() {
                dots.push(entry.inode);
            }
            true
        }).unwrap();
        assert_eq!(dots, [ROOT, ROOT], "`..` of / is / itself");
        // getdents records of /bin: `.` and `..` first, then the programs, with chained offsets.
        let bin = lookup("/bin").unwrap();
        let mut bytes = Vec::new();
        let (used, end) = dirents_at(bin.number, 0, 4096, |record| bytes.extend_from_slice(record)).unwrap();
        assert_eq!((used, end), (bytes.len(), bin.size));
        let mut at = 0;
        let mut seen = Vec::new();
        let mut last_off = 0;
        while at < bytes.len() {
            let length = u16::from_le_bytes([bytes[at + 8], bytes[at + 9]]) as usize;
            let off = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            assert!(off > last_off, "d_off grows");
            last_off = off;
            let name = &bytes[at + 11..at + length];
            let name = &name[..name.iter().position(|&b| b == 0).unwrap()];
            seen.push((String::from_utf8_lossy(name).into_owned(), bytes[at + 10]));
            at += length;
        }
        assert_eq!(&seen[..3], &[(".".into(), 4), ("..".into(), 4), ("hello".into(), 8)]);
        assert_eq!(seen.len(), names.len() + 2);
    }

    #[test_case]
    fn stat_of_the_real_disk() {
        let text = lookup("/hello.txt").unwrap();
        let bytes = stat_bytes(&text);
        let word = |bytes: &[u8; STAT_SIZE], index: usize| u32::from_le_bytes(bytes[4 * index..4 * index + 4].try_into().unwrap());
        assert_eq!(word(&bytes, 0), text.number);
        assert_eq!(word(&bytes, 1) & 0xF000, 0x8000, "S_IFREG");
        assert_eq!(word(&bytes, 5), text.size);
        assert_eq!(word(&bytes, 6), 2, "one 1 KiB block: 2 sectors");
        assert_eq!(word(&stat_bytes(&lookup("/bin").unwrap()), 1) & 0xF000, 0x4000, "S_IFDIR");
    }

    #[test_case]
    fn read_at_crosses_every_kind_of_block() {
        // test/big.bin (run.py, test mode): each 4-byte value holds its offset / 4.
        let big = lookup("/test/big.bin").unwrap();
        assert_eq!(big.size(), 300 * 1024);
        let word = |offset: usize| {
            let mut bytes = [0u8; 4];
            assert_eq!(big.read_at(offset, &mut bytes), Ok(4));
            u32::from_le_bytes(bytes)
        };
        // Direct, single indirect (from 12 KiB), double indirect (from 268 KiB), and the last value.
        for offset in [0, 1020, 1024, 11 * 1024 + 512, 12 * 1024, 100 * 1024 + 4, 268 * 1024 - 4, 268 * 1024, 290 * 1024 + 508, 300 * 1024 - 4] {
            assert_eq!(word(offset), (offset / 4) as u32, "offset {offset}");
        }
        // A read across a block boundary and the single/double-indirect boundary.
        let mut bytes = [0u8; 2048];
        assert_eq!(big.read_at(268 * 1024 - 1024, &mut bytes), Ok(2048));
        assert!(bytes.chunks(4).enumerate().all(|(i, w)| u32::from_le_bytes(w.try_into().unwrap()) == (267 * 256 + i) as u32));
        assert_eq!(big.read_at(300 * 1024, &mut bytes), Ok(0), "past the end");
    }

    #[test_case]
    fn the_real_disk_takes_a_file_and_gives_its_space_back() {
        let free = || with_fs(|fs, disk| fs.free_counts(&mut super::reader(disk))).unwrap();
        let before = free();
        let (file, created) = create(ROOT, "/test/written.txt", true).unwrap();
        assert!(created);
        assert_eq!(write_file(file.number, 0, false, b"written by the kernel"), Ok((21, 21)));
        assert_eq!(write_file(file.number, 0, true, b"!"), Ok((1, 22)), "O_APPEND: at the end");
        let mut bytes = [0u8; 22];
        assert_eq!(read_file(file.number, 0, &mut bytes), Ok(22));
        assert_eq!(&bytes, b"written by the kernel!");
        assert_eq!(free(), (before.0 - 1, before.1 - 1));
        assert_eq!(read_file(lookup("/bin").unwrap().number, 0, &mut bytes), Err(FsError::IsADirectory));
        mkdir(ROOT, "/test/d").unwrap();
        assert_eq!(rmdir(ROOT, "/test", |_| false), Err(FsError::NotEmpty));
        rmdir(ROOT, "/test/d", |_| false).unwrap();
        unlink(ROOT, "/test/written.txt", |_| false).unwrap();
        assert_eq!(free(), before);
        assert_eq!(lookup("/test/written.txt").err(), Some(FsError::NotFound));
    }

    #[test_case]
    fn the_summary_names_the_disk_and_its_file_system() {
        let mut text = crate::testing::Text::new();
        summary(&mut text).unwrap();
        assert!(text.as_str().starts_with("disk: ATA primary master, "), "{}", text.as_str());
        assert!(text.as_str().contains("; ext2: 1024-byte blocks, "), "{}", text.as_str());
    }
}
