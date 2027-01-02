# ext2 file system

Steps 15 and 17. [`kernel/src/ext2.rs`](../../kernel/src/ext2.rs) reads and writes the disk's file
system: ext2, the Unix file system Linux used before ext3 and ext4. `run.py` builds the image with
`mke2fs` ([run-py.md](../toolchain/run-py.md#user-programs)), QEMU attaches a copy of it as the
primary IDE disk, and the kernel reads and writes it sector by sector through the ATA driver
([ata.md](ata.md)). Step 17 added writing: files are created, written, truncated and removed, and
directories made and removed ([Writing](#writing-step-17)). After each run `e2fsck` checks what the
kernel wrote.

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
| 12, 16 | free blocks, free inodes | Shown by `disk`; changed by every allocation (step 17) |
| 20 | `s_first_data_block` | 1 with 1 KiB blocks; the group table is the block after it |
| 24 | `s_log_block_size` | Block size = 1024 << this |
| 32, 40 | blocks per group, inodes per group | To find an inode's group |
| 84 | `s_first_ino` | The first inode a new file may get (11); those below are reserved |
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
| 8, 12, 16 | atime, ctime, mtime (0 in the image; a write sets them, [rtc.md](rtc.md)) |
| 20 | `i_dtime`: when it was deleted (0: in use) |
| 26 | `i_links_count` |
| 28 | `i_blocks`: the space taken, in 512-byte units, data and indirect blocks |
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
| `Fs::entries_from(dir, offset, visit)` | The same from byte `offset`: from the record there, or the next one if `offset` is inside a record (the block is walked from its start); past the size `BadOffset`; `visit` also gets the offset of the next record (`d_off`) |
| `Fs::dirents_at(dir, offset, room, emit)` | `getdents` records ([syscalls.md](syscalls.md#getdents-records)) from `offset`, built one at a time in a 268-byte stack buffer (`dirent_record`) and given to `emit` while they fit in `room`; the bytes and the offset to go on from. `TooSmall` if not even the first fits |
| `Fs::lookup(path)`, `Fs::lookup_from(start, path)` | Component by component from inode 2 (an absolute path) or from the directory inode `start` (a relative one: the cwd): the directory's entries, the next inode |

The parsing code takes a *read sector* function (`ReadSector`); the writing code a `Disk` (read,
write, flush; `reader(disk)` turns one into the other). The kernel passes `Ata` (the ATA driver),
the tests `Memory`, an image in memory.

`entries_from` at an offset inside a record (left by an `lseek`) goes on from the next record, not
`BadOffset`: step 17 can merge records, so an offset `getdents` gave may now be inside one.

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

## Writing (step 17)

### Allocation

| Step | What |
|------|------|
| A block | `alloc_block(goal)`: the first clear bit of the group's block bitmap (from the goal group, then around), set; the group's and the superblock's free block count down by one; the block zero-filled (so a new indirect block holds no stale pointers and a hole reads as zeros) |
| An inode | `alloc_inode(goal, dir)`: the first clear bit of the inode bitmap from `s_first_ino`; free inode count down; for a directory the group's used-directories count up |
| Back | `free_block`, `free_inode`: the bit cleared (a bit already clear is `Damaged`), the counts up; a freed inode gets `i_dtime` = now (at least 1) and 0 links |
| Goal | The group of the file's inode (or the parent's, for a new inode): a file's blocks stay near it |
| Counts | Kept only on the disk, in the primary superblock and the group descriptors, never in `Fs`: `e2fsck -n` compares exactly those with the bitmaps. The backup superblocks `mke2fs` wrote are never touched |

### File data

| Function | What |
|----------|------|
| `write_at(inode, offset, bytes)` | Sector by sector: `map_block(index, allocate)` finds the data block, allocating it and the indirect blocks on the way (direct, single-, double-indirect); a partial sector is read first. A write past the end leaves a hole. Size, `i_blocks`, mtime and ctime are updated and the inode written. The disk full after some bytes: a short count; before any: `NoSpace` |
| `truncate(inode)` | Frees every data and indirect block (`free_tree`), size 0, no pointers (for `O_TRUNC`, and before freeing an inode) |

Triple-indirect blocks are not written: a file stops at 65,804 blocks, about 64 MiB (`TooBig`, −EFBIG).

### Directories

| Function | What |
|----------|------|
| `add_entry(dir, name, inode, kind)` | The first record whose slack (length − what it needs) holds the new one is split: it keeps what it needs, the new record gets the rest; an empty record (inode 0) is reused; no room in any block: a new zeroed block at the end, one record over all of it |
| `remove_entry(dir, name)` | The record is merged into the one before it in its block; the first record of a block gets inode 0 instead. A directory never shrinks |
| `create(start, path, exclusive)` | `open` with `O_CREAT`: the file, or a new inode (mode 0644, one link, the times now) and its entry. `exclusive` (`O_EXCL`): `Exists` if it was there. A directory there: `IsADirectory` |
| `mkdir(start, path)` | A new inode (0755, two links), one block with `.` and `..`, the entry in the parent, whose link count grows by one (the new `..`; at 65000: `TooManyLinks`) |
| `rmdir(start, path, busy)` | Only `.` and `..` left (else `NotEmpty`); not `/` and not any process's cwd (`busy`, else `Busy`); the entry removed, the parent's link count down, blocks and inode freed |
| `unlink(start, path, open)` | A file's entry removed and its link count down; at 0 links its blocks and inode are freed, unless `open(inode)` says an fd still holds it |
| `release(inode)` | The last `close` of such a file: frees it if it still has 0 links and is not freed yet (`i_dtime` 0) |
| `split(path)` | The parent and the last name of a path to create or remove: `Invalid` for `.` and `..`, `Busy` for `/` |

Errors undo what they can: `mkdir` frees its inode and block if adding the entry fails.

### Write order and the lock

| Point | What |
|-------|------|
| `FS` | A `SleepLock` ([spin-lock.md](spin-lock.md#sleeplock-step-17)) held for each whole operation, reads too, so no one sees a half-written directory or bitmap. A task that finds it taken sleeps; interrupts stay on |
| Flush | `changing(…)` runs a writing operation with `FS` held and sends FLUSH CACHE afterwards, also after an error (some sectors may have been written) |
| Order | Bitmap and counts before the data, the inode last; an entry is removed before its inode is freed. A crash in between leaves a lost block or inode, which `e2fsck` fixes, never two files sharing a block. There is no journal |
| Inode copies | From step 17 an `Inode` goes stale: an fd keeps the inode number and reads the inode again at each use ([process.md](process.md)) |

## Use

| Function | Gives | Used by |
|----------|-------|---------|
| `init()` | Mounts the disk: superblock, group table | `kmain`, after `tasks::init` |
| `mounted()` | The file system, or `NotMounted` | `run` (no programs without it), `process::open` (no writing without it: −EROFS) |
| `lookup(path)`, `lookup_from(start, path)` | An `Inode`, a copy that is good only while nothing writes | `process::resolve` (`open`, `stat`, `chdir`, and `find_program` for a path), `find_program` for `/bin/NAME` |
| `inode(number)` | The inode, read now | `fstat`, `lseek`, `close` |
| `Inode::read_at` | File bytes, `FS` held | `process::headers`, `user::map_segments` |
| `read_file(number, offset, buffer)`, `write_file(number, offset, append, bytes)` | The `read` and `write` syscalls on a file fd; `write_file` returns the count and the new end | `syscall.rs` |
| `create`, `truncate`, `mkdir`, `rmdir`, `unlink`, `release` | As above, on the disk, with `FS` held and a flush after | `process.rs` (`open`, `unlink`, `mkdir`, `rmdir`, `close`) |
| `free_counts()` | Free blocks and inodes | `disk`, the tests |
| `dirents_at(number, offset, room, emit)` | `getdents` records | The `getdents` syscall |
| `stat_bytes(inode)` | `struct stat`, 44 bytes ([syscalls.md](syscalls.md#struct-stat)); `i_blocks` (inode offset 28) is read as `Inode::sectors` | The `stat` and `fstat` syscalls |
| `list(dir)` | The entries as names and inode numbers | `run` (the list of `/bin`), `disk` |
| `summary(out)` | The boot line: `disk: ATA primary master, 5632 sectors (2816 KiB); ext2: 1024-byte blocks, 352 inodes (327 free), 2816 blocks (781 free)` | `kmain` |
| `report(out)` | The `disk` command: the boot line, `mounted at /: ext2, read-write`, then every directory and file with its inode number and size | `command_line` ([command-line.md](command-line.md)) |

## Not supported

| Missing | Comes with |
|---------|------------|
| `rename`, `link`, `chmod`, times set by a program | Later |
| Symlinks, devices | Later |
| Block sizes other than 1024, revision 0, triple-indirect blocks, a journal | Not planned |
| Permissions | Modes and owners are read and set (0644, 0755, owner 0), not enforced |
| A block cache | Later: every operation reads and writes the disk directly |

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
| `entries_from_starts_at_a_record` | From 0, 12, an inode 0 record, the size (nothing), inside a record (the next record), past the size (`BadOffset`); the next offsets |
| `dirents_are_records_that_fit` | The bytes of the records, `d_type`, a buffer for one record, `TooSmall`, the end |
| `stat_bytes_are_eleven_words` | The fields of `struct stat`, `i_blocks` read |
| `the_tree_is_on_the_disk` | The real disk: `/bin/hello` is an ELF, `/hello.txt`'s text, the path rules; `/` lists `lost+found`, `bin`, `hello.txt`, `test` |
| `bin_holds_every_program_and_dot_entries` | `/bin` lists the programs in order; `.` and `..` of `/` are inode 2; `getdents` records of `/bin`: `.` and `..` first, types, growing `d_off` |
| `stat_of_the_real_disk` | `/hello.txt`: its inode, `S_IFREG`, size, 2 sectors; `/bin`: `S_IFDIR` |
| `read_at_crosses_every_kind_of_block` | `/test/big.bin` (300 KiB, test image only): 32-bit values checked in the direct, single- and double-indirect ranges and across their boundaries |
| `the_summary_names_the_disk_and_its_file_system` | The boot line |
| `split_gives_the_parent_and_the_name` | `a`, `/a`, `/a/b/`, `a//b`, `/` (`Busy`), `a/..` (`Invalid`), empty (`NotFound`) |
| `blocks_and_inodes_are_taken_and_given_back` | On `formatted()`, an image in memory: the bitmap bit and the counts (superblock, group, used directories) after alloc and free; the first inode is 11; a block freed twice is `Damaged`; `i_dtime` set |
| `write_at_fills_holes_and_indirect_blocks` | `create` with and without `O_EXCL`; writes in a direct, across a single-indirect and in a double-indirect block, holes between; read back (zeros after the data); `i_blocks`; `truncate` gives every block back |
| `a_full_disk_gives_a_short_write_then_no_space` | A write larger than the free space: 55 blocks written, then `NoSpace`; `mkdir` on the full disk gives its inode back; truncate restores the counts |
| `entries_split_records_merge_back_and_add_blocks` | Four 255-byte names: three fill block 0, the fourth adds block 1; removing merges one record into the one before and sets a block's first to inode 0; a new name reuses the slack |
| `mkdir_and_rmdir_keep_links_and_counts` | Links of the new directory and its parent, the used-directories count, `.` and `..`; `Exists`, `NotFound`, `NotADirectory`, `NotEmpty`, `IsADirectory` (unlink), `Busy` (a cwd) |
| `an_open_file_is_freed_at_its_release` | `unlink` with the file open: the name goes, the inode and data stay readable; `release` frees them; a second `release` does nothing |
| `the_real_disk_takes_a_file_and_gives_its_space_back` | On the real disk under `/test`: create, write, append, read back, mkdir, rmdir, unlink; the free counts are back at the end |

Every test that writes ends with the free counts it started with.
