# The ELF loader

Step 12. [`elf.rs`](../../kernel/src/elf.rs) checks a user program's ELF file and lists what to
load; [`user.rs`](../../kernel/src/user.rs) maps it ([user-mode.md](user-mode.md)). Minimal on
purpose: the programs come from our own [`user/` crate](../user/README.md), linked by its own
script. Step 13 builds on it for programs from a ramdisk.

## Checks

`elf::parse(bytes)` returns an `Image` (the entry and up to 8 segments) or the first error:

| Check | Error |
|-------|-------|
| At least the 52-byte header | `TooShort` |
| `\x7fELF` | `BadMagic` |
| 32-bit (class 1) | `Not32Bit` |
| Little-endian | `NotLittleEndian` |
| Version 1 | `BadVersion` |
| `ET_EXEC` (a static executable, no relocation) | `NotExecutable` |
| `EM_386` | `WrongMachine` |
| The program header table inside the file | `HeadersOutsideFile` |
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
| Bytes | The ramdisk file, in place through the direct map (the module lies in RAM `frames` reserved at step 8; [ramdisk.md](ramdisk.md)) |
| Pages | Each page any segment touches gets one fresh zeroed frame, U/S = 1, writable if any segment on it has `PF_W` (two segments may share a page) |
| Copy | The file bytes, written through the direct map, not the user address: CR0.WP stops the kernel from writing a read-only page. The rest of `memsz` stays zero (`.bss`) |
| Failure | `finish` unmaps and frees every page in the user page tables, so a half-loaded program leaves nothing |

## Tests

| Test | Checks |
|------|--------|
| `the_elf_loader_reads_a_good_file` | A hand-made 100-byte file: entry, one segment with its fields |
| `the_elf_loader_refuses_bad_files` | The same file changed one field at a time: each error above |
