# ext2info.py: facts from the disk image

[`tools/viz/ext2info.py`](../../tools/viz/ext2info.py) reads an ext2 image and writes JSON facts
about it. The file system page ([fs-page.md](fs-page.md)) is drawn from these facts.

```sh
tools/viz/ext2info.py                       # target/user/disk.img, JSON to stdout
tools/viz/ext2info.py target/user/disk.test.img -o facts.json
```

Exit status: 0 written, 2 if the image is missing or not one it reads.

## What it reads

It reads the same subset as the kernel's driver ([ext2.md](../kernel/ext2.md)): revision 1, 1 KiB
blocks, and block pointers up to double indirect. Anything else raises `Ext2Error`, as the kernel
refuses it. A cut or damaged image also gives `Ext2Error` (never `IndexError` or `struct.error`), so
`/fs` answers 503 and `fs_page.py` exits 2. The reader is a second, separate implementation in Python, so the tests can compare it
with `debugfs`.

| Step | From |
|------|------|
| Superblock | Byte 1024: the fields in `SUPER_FIELDS`, each with its offset and meaning |
| Group descriptors | The block after the superblock, 32 bytes per group |
| Inodes in use | The inode bitmap, then the inode table; inodes with 0 links are skipped (except 1 and 2) |
| File blocks | The 15 pointers: direct, single indirect, double indirect. A 0 pointer is a hole |
| Directories | The dirents of every directory block, with a damage check on each record length and on room for the next header |
| Roles | What each block is (below). Blocks the bitmap marks as used but no file owns are `reserved` |
| Tree | A walk from inode 2, at most 16 levels deep |

## The facts

| Key | Holds |
|-----|-------|
| `image` | File name, bytes, sectors, SHA-256 |
| `block_size`, `sector_size`, `inode_size` | 1024, 512, 128 on today's disk |
| `superblock` | `[{offset, name, value, about}]` |
| `groups` | `[{block_bitmap, inode_bitmap, inode_table, free_blocks, free_inodes, directories}]` |
| `inode_table_blocks` | Blocks per group's inode table |
| `roles` | One entry per block: `boot`, `superblock`, `group-table`, `block-bitmap`, `inode-bitmap`, `inode-table`, `directory`, `data`, `indirect`, `reserved`, `free` |
| `owners` | One entry per block: the inode that owns it, or 0 |
| `inodes` | Keyed by number: `mode`, `type`, `permissions`, `uid`, `gid`, `size`, `links`, times, `pointers` (all 15), `location` (group, index, block, byte, sector, byte in the sector), `data_blocks` (disk block of each file block, 0 for a hole), `indirect_blocks` |
| `indirect_blocks` | `[{block, level, first_file_block, pointers}]`. `level` is `single`, `double` (the top block) or `double-2` (a block it points at). `pointers` lists `[slot, block]` for the non-zero slots |
| `directories` | Keyed by inode: the dirents, each with `inode`, `record_length`, `name_length`, `type`, `name`, and where it is (`block`, `file_block`, `offset`, `sector`) |
| `paths`, `tree` | Inode → path; the paths in directory order with type, depth and size |

## Tests

[`tools/viz/test_ext2info.py`](../../tools/viz/test_ext2info.py) makes an image with
`run.build_disk`, using two made-up programs and a few files, in test mode so it has `test/big.bin`.
The tests are skipped if e2fsprogs is not installed.

| Test | Checks |
|------|--------|
| Every block has one role | The number of blocks and free blocks match the superblock; no block belongs to two files |
| Tree matches the archive | The paths, sizes and permissions are the ones `run.disk_entries` gave |
| Data blocks hold the file | Reading `test/big.bin` through `data_blocks` gives `run.big_file()`; it uses single, double and second-level indirect blocks |
| Blocks match debugfs | Our data and indirect blocks are the ones `debugfs -R "blocks PATH"` lists |
| Inode location, dirents | Inode 2 is index 1 of the table; `/`'s records fill one block; each entry's inode has that name |
| Page | `fs_page.build` fills every slot and embeds the facts unchanged; the cache rebuilds |
| Damaged | A dirent ending at byte 1020; an image cut after 8 KiB |
| Errors | Not ext2, too small, `fs_page.py` exits 2 for a missing image |
