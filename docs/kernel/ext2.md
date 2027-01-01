# ext2 file system

Step 15. [`kernel/src/ext2.rs`](../../kernel/src/ext2.rs) reads the disk's file system: ext2, the
Unix file system Linux used before ext3 and ext4. It is read-only for now. `run.py` builds the image
with `mke2fs` ([run-py.md](../toolchain/run-py.md#user-programs)), QEMU attaches it as the primary
IDE disk, and the kernel reads it sector by sector through the ATA driver ([ata.md](ata.md)).

It replaced a tar archive (steps 13 and 13f): tar has no directories as objects, no inodes, and a
file in it cannot grow. ext2 has what POSIX describes: paths and directories, inodes with owner,
mode, times and link count, and room to write later.

The visualiser's file system page shows this disk block by block: [fs-page.md](../viz/fs-page.md).

## The disk

```
 block 0      ┌──────────────────────────┐  sectors 0-1: the boot block, unused
 block 1      │ superblock               │  sectors 2-3 (byte 1024): sizes and counts
 block 2      │ group descriptor table   │  per group: where its bitmaps and inode table are
 block 3      │ block bitmap             │  1 bit per block: used or free
 block 4      │ inode bitmap             │  1 bit per inode
 block 5      │ inode table              │  128 bytes per inode, numbered from 1
   …          │ …                        │
              ├──────────────────────────┤
              │ data blocks              │  file contents, directories, indirect blocks
              │ …                        │
              └──────────────────────────┘
```

A block is 1024 bytes here: two sectors. `run.py`'s image is small enough for one *block group*;
a bigger disk repeats bitmaps and inode table once per group (8192 blocks each). The numbers above
are those of `disk.img`; the kernel reads them from the superblock and the group descriptors rather
than assuming them.

| Inode | Is |
|-------|----|
| 1 | Bad blocks list (unused) |
| 2 | `/`, the root directory |
| 11 | `/lost+found`: `mke2fs` always makes it, and `e2fsck` puts lost files there |
| 12 and up | The files and directories `mke2fs -d` copied in |

### The superblock

1024 bytes at byte 1024 of the disk. The fields read:

| Offset | Field | Use |
|--------|-------|-----|
| 0 | `s_inodes_count` | Highest inode number |
| 4 | `s_blocks_count` | Blocks in the file system; checked against the disk's size |
| 12, 16 | free blocks, free inodes | Shown by `disk` |
| 20 | `s_first_data_block` | 1 with 1 KiB blocks; the group table is the block after it |
| 24 | `s_log_block_size` | Block size = 1024 << this |
| 32, 40 | blocks per group, inodes per group | To find an inode's group |
| 56 | `s_magic` | 0xEF53 |
| 76 | `s_rev_level` | 1 ("dynamic": the inode size is in the superblock) |
| 88 | `s_inode_size` | 128 here |
| 96 | `s_feature_incompat` | Features a reader must understand |

The checks, in order (`Fs::parse_super`); a failure leaves the kernel with no file system and one
warning line at boot:

| Check | Refused with |
|-------|--------------|
| Magic 0xEF53 | `not ext2 (magic …)` |
| Revision 1 | `ext2 revision N (only 1 is read)` |
| 1024-byte blocks | `N-byte blocks (only 1024 are read)`; 2048 and 4096 would be untested |
| Inode size 128 or more, a power of two, at most a block | `inode size N` |
| `s_feature_incompat` holds only `filetype` (0x2) | `unsupported ext2 features 0x…` (extents, 64-bit, compression, …) |
| Blocks and inodes per group not 0 | `0 blocks or inodes per group` (they divide) |
| At most 8192 blocks and inodes per group (one bitmap block) | `over 8192 blocks or inodes per group`; also keeps index × inode size in range |
| `s_first_data_block` = 1 (the only value with 1 KiB blocks) | `first data block N (1 with 1024-byte blocks)` |
| Blocks × 2 sectors within the disk, and more than the superblock and group table | `more blocks than the disk holds` |

The compatible and read-only-compatible features are not checked: a reader may ignore them.

### Inodes

Inode *n* is in group (*n* − 1) / inodes per group, at index (*n* − 1) mod inodes per group of that
group's inode table. An inode is 128 bytes and its size is a power of two, so it never crosses a
sector: one 512-byte read.

| Offset | Field |
|--------|-------|
| 0 | `i_mode`: type (top 4 bits: 0x8 file, 0x4 directory, 0xA symlink) and permissions |
| 2, 24 | `i_uid`, `i_gid` (low 16 bits; 0 here) |
| 4 | `i_size`: bytes |
| 8, 12, 16 | atime, ctime, mtime (0 here) |
| 26 | `i_links_count` |
| 40 | `i_block[15]`: block pointers |
| 108 | `i_size_high`: a regular file of 4 GiB or more is refused (`TooBig`) |

### Block pointers

```
 i_block[0..11]  ──▶ data blocks 0-11 of the file (12 KiB)
 i_block[12]     ──▶ an indirect block: 256 pointers ──▶ data blocks 12-267
 i_block[13]     ──▶ a block of 256 pointers ──▶ 256 indirect blocks ──▶ data blocks 268-65803
 i_block[14]     ──▶ triple indirect: not read (files over 64 MiB; the machine has 32 MiB)
```

A pointer of 0 inside the file is a *hole*: it reads as zeros. A pointer at or past
`s_blocks_count` means a damaged file system (`Damaged`, the syscalls give −EIO).

### Directories

A directory is a file of *dirents*, packed into its blocks:

| Offset | Field |
|--------|-------|
| 0 | inode number (0: an unused entry, skipped) |
| 4 | record length: to the next entry; the last one in a block runs to the block's end |
| 6 | name length |
| 7 | file type (the `filetype` feature: 1 file, 2 directory, 7 symlink) |
| 8 | the name, not NUL-terminated |

Every directory starts with `.` (itself) and `..` (its parent; `/`'s parent is `/`). A dirent never
crosses a block but may span its two sectors, so `entries()` reads a whole block at a time into a
1 KiB buffer on the heap (not on the 16 KiB kernel stack). A record length under 8, not a multiple
of 4, past the block's end, or shorter than its name is `Damaged`, and so are fewer than 8 bytes left
for the next header.

## Reading

Nothing reads a whole block onto the stack. Byte *b* of block *n* is in sector *n* × 2 + *b* / 512:

| Function | Reads |
|----------|-------|
| `Fs::read_inode(n)` | One sector of the inode table |
| `Fs::read_at(inode, offset, buffer)`, `Inode::read_at` | Sector by sector: for each, the block pointer (direct, or from an indirect block), then the data sector. The last pointer sector read is kept for the call, one per level (the top of the double-indirect block; the single-indirect block or a block below the top), so a run of blocks reads each pointer sector once. Returns the count, 0 at the end |
| `Fs::entries(dir, visit)` | Each block of the directory, then each dirent |
| `Fs::entries_from(dir, offset, visit)` | The same from byte `offset`, which must be the start of a record (the block is walked from its start to check it) or the directory's size, else `BadOffset`; `visit` also gets the offset of the next record (`d_off`) |
| `Fs::dirents_at(dir, offset, room, emit)` | `getdents` records ([syscalls.md](syscalls.md#getdents-records)) from `offset`, built one at a time in a 268-byte stack buffer (`dirent_record`) and given to `emit` while they fit in `room`; the bytes and the offset to go on from. `TooSmall` if not even the first fits |
| `Fs::lookup(path)`, `Fs::lookup_from(start, path)` | Component by component from inode 2 (an absolute path) or from the directory inode `start` (a relative one: the cwd): the directory's entries, the next inode |

The parsing code takes a *read sector* function: the kernel passes `ata::read`, the tests an
image in memory.

### Paths

| Path | Gives |
|------|-------|
| `/bin/hello` | The file |
| `bin/hello` | From the start directory (`lookup_from`; the process's cwd, [process.md](process.md#current-directory)); `lookup` starts at `/` |
| `//bin///hello` | The same: repeated `/` count as one |
| `/bin/../hello.txt`, `/bin/./hello` | `.` and `..` are ordinary dirents |
| `/bin/` | `/bin`; a trailing `/` needs a directory |
| `/hello.txt/`, `/hello.txt/x` | `NotADirectory` (−ENOTDIR from every syscall) |
| `""` | `NotFound` |
| Over 255 bytes | `NameTooLong` |

Symlinks are not followed: `open` gives −ENXIO, `exec` −ENOEXEC, `stat` the link's own inode.

## Use

| Function | Gives | Used by |
|----------|-------|---------|
| `init()` | Mounts the disk: superblock, group table | `kmain`, after `tasks::init` |
| `mounted()` | The file system, or `NotMounted` | `run` (no programs without it) |
| `lookup(path)`, `lookup_from(start, path)` | An `Inode` (a copy: the disk is read-only, so it never goes stale) | `process::resolve` (`open`, `stat`, `chdir`, and `find_program` for a path), `find_program` for `/bin/NAME` |
| `Inode::read_at` | File bytes | `process::headers`, `user::map_segments`, the `read` syscall |
| `dirents_at(dir, offset, room, emit)` | `getdents` records | The `getdents` syscall |
| `stat_bytes(inode)` | `struct stat`, 44 bytes ([syscalls.md](syscalls.md#struct-stat)); `i_blocks` (inode offset 28) is read as `Inode::sectors` | The `stat` and `fstat` syscalls |
| `list(dir)` | The entries as names and inode numbers | `run` (the list of `/bin`), `disk` |
| `summary(out)` | The boot line: `disk: ATA primary master, 5632 sectors (2816 KiB); ext2: 1024-byte blocks, 352 inodes (327 free), 2816 blocks (781 free)` | `kmain` |
| `report(out)` | The `disk` command: the boot line, `mounted at /: ext2, read-only`, then every directory and file with its inode number and size | `command_line` ([command-line.md](command-line.md)) |

## Not supported

| Missing | Comes with |
|---------|------------|
| Writing, creating, deleting | A later step: block and inode allocation, then `e2fsck` checks what the kernel wrote |
| Symlinks, devices | Later |
| Block sizes other than 1024, revision 0, triple-indirect blocks | Not planned |
| Permissions | Modes and owners are read, not enforced |
| A block cache | With writing |

## Tests

| Test | Checks |
|------|--------|
| `the_superblock_is_checked` | A good superblock, then each refusal: magic, revision 0, 2048-byte blocks, 0 blocks per group, too many inodes per group, first data block 0 and 0xFFFFFFFF, too few blocks, an unknown feature (extents), inode size 100, more blocks than the disk |
| `inodes_outside_the_table_are_damaged` | Inode 0 and past `s_inodes_count` (an image in memory) |
| `read_at_follows_direct_and_indirect_pointers_and_holes` | Across a data block, a hole and the next; the single-indirect block; the end of the file |
| `a_pointer_past_the_end_is_damaged`, `a_file_of_4_gib_is_too_big` | `Damaged`, `TooBig` |
| `broken_dirents_are_damaged` | Record length 0, 6, past the block; a name longer than its record; records that end at byte 1020 |
| `two_groups_have_two_inode_tables` | `read_groups` with 2 groups of 32 blocks; an inode in each group |
| `double_indirect_reads_each_pointer_sector_once` | 2 blocks under the double-indirect block: 4 data sectors and 2 pointer sectors read |
| `lookup_walks_the_tree` | Every row of the path table above, on an image in memory; `lookup_from` a directory and from a file |
| `entries_from_starts_at_a_record` | From 0, 12, an inode 0 record, the size (nothing), inside a record and past the size (`BadOffset`); the next offsets |
| `dirents_are_records_that_fit` | The bytes of the records, `d_type`, a buffer for one record, `TooSmall`, the end |
| `stat_bytes_are_eleven_words` | The fields of `struct stat`, `i_blocks` read |
| `the_tree_is_on_the_disk` | The real disk: `/bin/hello` is an ELF, `/hello.txt`'s text, the path rules; `/` lists `lost+found`, `bin`, `hello.txt`, `test` |
| `bin_holds_every_program_and_dot_entries` | `/bin` lists the programs in order; `.` and `..` of `/` are inode 2; `getdents` records of `/bin`: `.` and `..` first, types, growing `d_off` |
| `stat_of_the_real_disk` | `/hello.txt`: its inode, `S_IFREG`, size, 2 sectors; `/bin`: `S_IFDIR` |
| `read_at_crosses_every_kind_of_block` | `/test/big.bin` (300 KiB, test image only): 32-bit values checked in the direct, single- and double-indirect ranges and across their boundaries |
| `the_summary_names_the_disk_and_its_file_system` | The boot line |
