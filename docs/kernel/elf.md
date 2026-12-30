# The ELF loader

Step 12. [`elf.rs`](../../kernel/src/elf.rs) checks a user program's ELF file and lists what to
load; [`user.rs`](../../kernel/src/user.rs) maps it ([user-mode.md](user-mode.md)). Minimal on
purpose: the programs come from our own [`user/` crate](../user/README.md), linked by its own
script. Step 13 builds on it for programs from a ramdisk, step 13f for programs on a disk.

## Checks

`elf::parse_headers(bytes, file_size)` returns an `Image` (the entry and up to 8 segments) or the
first error. `bytes` is the file's first page (at most `FIRST_PAGE`, 4096 bytes: all the loader
reads before it knows the segments); `file_size` is the whole file's, for the segment checks:

| Check | Error |
|-------|-------|
| At least the 52-byte header | `TooShort` |
| `\x7fELF` | `BadMagic` |
| 32-bit (class 1) | `Not32Bit` |
| Little-endian | `NotLittleEndian` |
| Version 1 | `BadVersion` |
| `ET_EXEC` (a static executable, no relocation) | `NotExecutable` |
| `EM_386` | `WrongMachine` |
| The program header table inside the first page | `HeadersOutsideFile` |
| Each `PT_LOAD`: its file bytes inside the file | `SegmentOutsideFile` |
| Each `PT_LOAD`: file size ≤ memory size | `FileLargerThanMemory` |
| Each `PT_LOAD`: inside 0x00400000–0x00800000 (the reserved program page table) | `SegmentOutsideWindow` |
| At most 8 `PT_LOAD` | `TooManySegments` |
| At least one `PT_LOAD` | `NoSegments` |
| The entry inside an executable segment | `EntryNotExecutable` |

Other segment types (`PT_GNU_STACK`, `PT_PHDR`) are ignored. `run` prints
`run: NAME: bad ELF: <reason>`.

## Loading

| Step | Detail |
|------|--------|
| Headers | The first page read from the disk into a fresh frame and checked, in `spawn` and again in the child (`process::headers`); the frame is freed, the `Image` is a copy |
| Pages | Each page any segment touches gets one fresh zeroed frame, U/S = 1, writable if any segment on it has `PF_W` (two segments may share a page) |
| Copy | The file bytes, read from the disk ([tarfs.md](tarfs.md)) straight into the frame through the direct map, not the user address: CR0.WP stops the kernel from writing a read-only page. The rest of `memsz` stays zero (`.bss`) |
| Failure | Out of memory or a disk error: `finish` unmaps and frees every page in the user page tables, so a half-loaded program leaves nothing |

## Tests

| Test | Checks |
|------|--------|
| `the_elf_loader_reads_a_good_file` | A hand-made 100-byte file: entry, one segment with its fields |
| `the_elf_loader_refuses_bad_files` | The same file changed one field at a time: each error above |
| `elf_headers_must_be_in_the_first_page` | Program headers past the first page refused; segments checked against the whole file's size |
