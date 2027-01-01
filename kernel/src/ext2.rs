//! The file system on the disk (step 15): ext2, read-only.
//!
//! `run.py` builds the image with `mke2fs -d` (1 KiB blocks, 128-byte inodes, only the `filetype`
//! feature). The disk is read in 512-byte sectors (`ata.rs`); a block is two of them. Nothing here
//! puts a whole block on the kernel stack: data, block pointers and inodes are read one sector at a
//! time, and a directory block goes into a heap buffer. The parsing code takes a "read sector"
//! function, so the tests can give it an image in memory. See `docs/kernel/ext2.md`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::ata::{self, DiskError, SECTOR_SIZE};
use crate::sync::{without_interrupts, SpinLock};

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

/// A "read sector" function: sector number (LBA) into the buffer.
pub trait ReadSector: FnMut(u32, &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {}
impl<F: FnMut(u32, &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError>> ReadSector for F {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsError {
    /// No disk, or not an ext2 this kernel reads.
    NotMounted,
    /// No such name.
    NotFound,
    /// A component of the path names something that is not a directory.
    NotADirectory,
    /// A path over [`PATH_MAX`] bytes.
    NameTooLong,
    /// Past what this kernel reads: triple-indirect blocks, or a file of 4 GiB or more.
    TooBig,
    /// The file system contradicts itself (a pointer past the end, a broken dirent).
    Damaged,
    /// A directory offset that is not the start of a record, or past the directory's end.
    BadOffset,
    /// The buffer cannot hold even the first `getdents` record.
    TooSmall,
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
            FsError::BadOffset => f.write_str("not the start of a directory entry"),
            FsError::TooSmall => f.write_str("buffer too small for the next directory entry"),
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

/// What the superblock and the block group descriptors say.
pub struct Fs {
    pub inodes_count: u32,
    pub blocks_count: u32,
    pub free_blocks: u32,
    pub free_inodes: u32,
    first_data_block: u32,
    blocks_per_group: u32,
    inodes_per_group: u32,
    inode_size: u32,
    /// Each group's inode table, its first block.
    inode_tables: Vec<u32>,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Fs {
    /// Check the superblock (the 1024 bytes at byte 1024 of the disk) against what this kernel
    /// reads. The inode tables come later ([`Fs::read_groups`]).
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
            free_blocks: u32_at(bytes, 12),
            free_inodes: u32_at(bytes, 16),
            first_data_block,
            blocks_per_group,
            inodes_per_group,
            inode_size: inode_size as u32,
            inode_tables: Vec::new(),
        })
    }

    /// The number of block groups.
    pub fn groups(&self) -> u32 {
        (self.blocks_count - self.first_data_block).div_ceil(self.blocks_per_group)
    }

    /// Read the block group descriptor table (the block after the superblock's) for each group's
    /// inode table. 32 bytes a group, so 16 a sector.
    pub fn read_groups(&mut self, read: &mut impl ReadSector) -> Result<(), FsError> {
        let table = self.first_data_block + 1;
        let mut sector = [0u8; SECTOR_SIZE];
        let mut loaded = u32::MAX;
        let mut tables = Vec::new();
        for group in 0..self.groups() {
            let byte = group * 32;
            let lba = self.sector(table, byte)?;
            if lba != loaded {
                read(lba, &mut sector)?;
                loaded = lba;
            }
            let inode_table = u32_at(&sector, (byte as usize % SECTOR_SIZE) + 8);
            if inode_table == 0 || inode_table >= self.blocks_count {
                return Err(FsError::Damaged);
            }
            tables.push(inode_table);
        }
        self.inode_tables = tables;
        Ok(())
    }

    /// The sector holding byte `byte` of block `block`.
    fn sector(&self, block: u32, byte: u32) -> Result<u32, FsError> {
        if block >= self.blocks_count {
            return Err(FsError::Damaged);
        }
        Ok(block * SECTORS_PER_BLOCK + byte / SECTOR_SIZE as u32)
    }

    /// Read inode `number`: its group's inode table, one sector.
    pub fn read_inode(&self, read: &mut impl ReadSector, number: u32) -> Result<Inode, FsError> {
        if number == 0 || number > self.inodes_count {
            return Err(FsError::Damaged);
        }
        let index = number - 1;
        let table = *self.inode_tables.get((index / self.inodes_per_group) as usize).ok_or(FsError::Damaged)?;
        let byte = (index % self.inodes_per_group) * self.inode_size;
        let block = table + byte / BLOCK_SIZE as u32;
        let mut sector = [0u8; SECTOR_SIZE];
        read(self.sector(block, byte % BLOCK_SIZE as u32)?, &mut sector)?;
        // The inode size is a power of two from 128 up, so an inode never crosses a sector.
        let at = byte as usize % SECTOR_SIZE;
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
    /// the record after the entry (`getdents`' `d_off`). `offset` must be the start of a record
    /// (the block is walked from its start to check it) or the directory's size (nothing to visit),
    /// else `BadOffset`. A block at a time into a heap buffer: a dirent may span the block's two
    /// sectors.
    pub fn entries_from(&self, read: &mut impl ReadSector, dir: &Inode, offset: u32, mut visit: impl FnMut(&Entry, u32) -> bool) -> Result<(), FsError> {
        if !dir.is_dir() {
            return Err(FsError::NotADirectory);
        }
        if offset > dir.size {
            return Err(FsError::BadOffset);
        }
        let mut block: Box<[u8; BLOCK_SIZE]> = Box::new([0; BLOCK_SIZE]);
        let mut base = offset as usize / BLOCK_SIZE * BLOCK_SIZE;
        // Records before this byte of the first block are walked over, not visited.
        let mut skip = offset as usize % BLOCK_SIZE;
        while base < dir.size as usize {
            if self.read_at(read, dir, base, &mut block[..])? != BLOCK_SIZE {
                return Err(FsError::Damaged); // a directory is whole blocks
            }
            let mut at = 0;
            while at < BLOCK_SIZE {
                if at + 8 > BLOCK_SIZE {
                    return Err(FsError::Damaged); // no room for a dirent header
                }
                let length = u16_at(&block[..], at + 4) as usize;
                let name_length = block[at + 6] as usize;
                if length < 8 || length % 4 != 0 || at + length > BLOCK_SIZE || name_length + 8 > length {
                    return Err(FsError::Damaged);
                }
                if at < skip {
                    at += length;
                    if at > skip {
                        return Err(FsError::BadOffset); // inside a record
                    }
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
            let mut found = None;
            self.entries(read, &inode, |entry| {
                if entry.name == word.as_bytes() {
                    found = Some(entry.inode);
                }
                found.is_none()
            })?;
            inode = self.read_inode(read, found.ok_or(FsError::NotFound)?)?;
        }
        if path.ends_with('/') && !inode.is_dir() {
            return Err(FsError::NotADirectory);
        }
        Ok(inode)
    }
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

/// A file's inode, copied: the disk is read-only, so the copy never goes stale.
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

    /// Bytes from the disk ([`Fs::read_at`] through `ata::read`).
    pub fn read_at(&self, offset: usize, buffer: &mut [u8]) -> Result<usize, FsError> {
        let fs = mounted()?;
        fs.read_at(&mut ata::read, self, offset, buffer)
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

/// The inode `path` names ([`Fs::lookup`] on the disk).
pub fn lookup(path: &str) -> Result<Inode, FsError> {
    mounted()?.lookup(&mut ata::read, path)
}

/// The inode `path` names from the directory inode `start` ([`Fs::lookup_from`] on the disk).
pub fn lookup_from(start: u32, path: &str) -> Result<Inode, FsError> {
    mounted()?.lookup_from(&mut ata::read, start, path)
}

/// `getdents` records of `dir` from `offset` ([`Fs::dirents_at`] on the disk).
pub fn dirents_at(dir: &Inode, offset: u32, room: usize, emit: impl FnMut(&[u8])) -> Result<(usize, u32), FsError> {
    mounted()?.dirents_at(&mut ata::read, dir, offset, room, emit)
}

/// The entries of `dir` without `.` and `..`, as (name, inode), for listings.
pub fn list(dir: &Inode) -> Result<Vec<(String, u32)>, FsError> {
    let mut names = Vec::new();
    mounted()?.entries(&mut ata::read, dir, |entry| {
        if !entry.is_dot() {
            names.push((String::from_utf8_lossy(entry.name).into_owned(), entry.inode));
        }
        true
    })?;
    Ok(names)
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

fn write_fs(out: &mut dyn fmt::Write, fs: &Fs) -> fmt::Result {
    writeln!(out, "ext2: {BLOCK_SIZE}-byte blocks, {} inodes ({} free), {} blocks ({} free)",
             fs.inodes_count, fs.free_inodes, fs.blocks_count, fs.free_blocks)
}

/// The `disk` command: the boot line, how it is mounted, then every file and directory with its
/// inode number and size.
pub fn report(out: &mut dyn fmt::Write) -> fmt::Result {
    summary(out)?;
    let Ok(fs) = mounted() else { return Ok(()) };
    writeln!(out, "mounted at /: ext2, read-only")?;
    writeln!(out, "  inode      size  path")?;
    let root = match fs.read_inode(&mut ata::read, ROOT) {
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
        match mounted().and_then(|fs| fs.read_inode(&mut ata::read, number)) {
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
        Fs { inodes_count: 16, blocks_count: IMAGE_BLOCKS, free_blocks: 0, free_inodes: 0, first_data_block: 1,
             blocks_per_group: 8192, inodes_per_group: 16, inode_size: 128, inode_tables: alloc::vec![INODE_TABLE] }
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
        put_u32(&mut image, 2, 2, INODE_TABLE); // group 0: bg_inode_table at byte 8
        put_u32(&mut image, 2, 8 + 2, 40); // group 1: byte 32 + 8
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
        assert_eq!(visited(6).err(), Some(FsError::BadOffset), "inside a record");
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
        assert_eq!(names, ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh", "stat", "fstest"]);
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
        let (used, end) = dirents_at(&bin, 0, 4096, |record| bytes.extend_from_slice(record)).unwrap();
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
    fn the_summary_names_the_disk_and_its_file_system() {
        let mut text = crate::testing::Text::new();
        summary(&mut text).unwrap();
        assert!(text.as_str().starts_with("disk: ATA primary master, "), "{}", text.as_str());
        assert!(text.as_str().contains("; ext2: 1024-byte blocks, "), "{}", text.as_str());
    }
}
