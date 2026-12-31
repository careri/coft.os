# The file system page

The file system page explains how the ext2 disk holds files, using this disk's own numbers. It is
drawn from [ext2info.py](ext2info.md)'s facts about `target/user/disk.img`. It is static: it shows the
image as built and does not change while the OS runs.

| Way | Command | Result |
|-----|---------|--------|
| From disk | `tools/viz/fs_page.py [IMAGE] [-o OUT]` | `target/viz/fs.html`, one self-contained file |
| Served | `tools/viz/server.py [--disk IMAGE]` | `GET /fs` (also `/fs.html`). The page is rebuilt when the image file changes |

`run.py` builds the image. Without one, `fs_page.py` exits 2 and the server answers 503.

## Files

| File | Role |
|------|------|
| [`tools/viz/fs_page.py`](../../tools/viz/fs_page.py) | `build(facts)` fills the template; `FsPageCache` gives the server the page for the current image |
| [`tools/viz/static/fs.html`](../../tools/viz/static/fs.html) | Template with the slots `/*FS_CSS*/`, `/*FS_JS*/` and `/*EXT2INFO*/null` |
| [`tools/viz/static/fs.css`](../../tools/viz/static/fs.css) | Colours for each block role. `boot.css` comes before it, for the shared colours and layout |
| [`tools/viz/static/fs.js`](../../tools/viz/static/fs.js) | Draws the page from `FACTS` |

The facts are embedded with `build_page.script_safe_json`, so a file name cannot end the `<script>`
element.

## What it shows

| Part | Shows |
|------|-------|
| Disk map | One square per block, 64 per row, coloured by role. Hover over a square to see the block number, its sectors and byte offset, what it holds, and which file and file block it is. Click a file's block to select that file |
| Superblock | The fields the kernel reads, with their offsets and meanings |
| Block groups | Each group's bitmaps and inode table, with the free counts |
| Explanation panels | Inode, directory, block pointers, and how the kernel reads a byte. Each uses this disk's sizes |
| Files | Every path, with its inode number and size. Click one to select it |
| Looking it up | The walk the kernel makes for the selected path: inode 2, then the dirent in each directory (block, byte, sector), then the next inode (block, byte, sector), and finally the file's data blocks |
| Its inode | Mode, size, links, owner, time, and where the inode is in the table |
| Block pointers | All 15 pointers. Each one is a file block, a hole, `pointers` (an indirect block) or unused |
| Indirect blocks | Each indirect block and its pointers, written as runs (`73–222`) |
| Directory entries | For a directory: each record's block and byte, inode, record length, type and name |

The selected file's data blocks, indirect blocks and the block holding its inode are outlined on the
map. When the page opens, `/bin/hello` is selected, because its holes (the ELF has gaps between its
segments) and its single indirect block show most of what the page explains.

The back link goes to `/` when the page is served, and to `boot.html` when it is opened from disk.
The start page links here with `fs.html`; the server answers that path too.
