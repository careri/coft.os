# The Multiboot information: `multiboot.rs`

[`kernel/src/multiboot.rs`](../../kernel/src/multiboot.rs) reads the Multiboot information
structure (MBI): the memory map, and what the loader put in memory. `_start` passes its physical
address (EBX) to `kmain` ([boot.md](boot.md)). `frames::init` parses it before `paging::init`,
through the boot mapping (physical 0–4 MiB at 0xC0000000, `phys_to_virt`), so every part read must
lie below 4 MiB: anything above panics with "Multiboot data above 4 MiB". QEMU puts it all below
1.5 MiB. Known limit: GRUB with an unstripped kernel probably puts the ELF section header table
higher.

| Abbreviation | Meaning |
|--------------|---------|
| MBI | Multiboot information structure |
| mmap | The MBI's memory map: (base, length, type) entries from the BIOS |
| E820 | The BIOS call behind the memory map |

## Only the fields whose flag is set

The MBI has no length field. Its first 32-bit value, `flags`, says which fields exist; only those are read.

| Bit | Field | Read | Reserved (never a free frame) |
|-----|-------|------|-------------------------------|
| 0 | `mem_lower`, `mem_upper` | `mem_upper`, as a fallback when there is no memory map | |
| 2 | `cmdline` | | the string |
| 3 | `mods_count`, `mods_addr` | | the module table, each module, each module's string |
| 5 | ELF section headers (`num`, `size`, `addr`) | | the header table, each section with a non-zero address (GRUB loads the symbol tables after the kernel) |
| 6 | `mmap_length`, `mmap_addr` | the memory map | the map |
| 9 | `boot_loader_name` | | the string |
| 4, 7, 8, 10, 11 | a.out symbols, drives, config table, APM, VBE | no | no |

The struct itself (88 bytes, up to the VBE fields) is reserved too. Strings are reserved up to
their NUL, at most 4 KiB.

QEMU 10 with `-kernel` and `-m 32M` gives flags 0x24F (bits 0, 1, 2, 3, 6, 9): the MBI at 0x9500,
the map at 0x9000 (6 entries), the command line and loader name strings right after the kernel
image.

## Walking the memory map

```
mmap_addr ─► ┌──────┬──────────┬──────────┬──────┐ ┌──────┬────
             │ size │ base u64 │ len u64  │ type │ │ size │ ...
             └──────┴──────────┴──────────┴──────┘ └──────┴────
               4 B  ◄────────── size bytes ──────►
```

| Rule | Why |
|------|-----|
| Next entry = this entry + `size` + 4 | `size` does not count itself, and may be more than 20 |
| Stop if `size` < 20, or the entry ends past `mmap_addr + mmap_length` | A broken map cannot make the walk read anywhere |
| End = `base + length`, saturating | No wrap-around in 64 bits; the frame allocator clips at 4 GiB |
| Unaligned reads (`read_unaligned`) | The 64-bit fields are only 4-byte aligned |
| Entries of length 0 skipped | Some BIOSes give them; `mem` would print `end - 1` below the start |

| Type | Name in `mem` |
|------|---------------|
| 1 | available: the only type handed out |
| 2 | reserved |
| 3 | ACPI reclaimable |
| 4 | ACPI NVS |
| 5 | bad |

No map (bit 6 clear): one available region of `mem_upper` KiB from 1 MiB (bit 0). Neither:
`frames::init` panics.

## What is kept

| Item | Kept as | Used by |
|------|---------|---------|
| `Info::regions()` | a copy, at most 32 entries (more are counted in `dropped_regions`) | `mem`; after step 9 the MBI may not be mapped |
| `Info::reserved()` | a copy, at most 48 ranges; more panics (a frame that must stay could be handed out) | the frame allocator |
| `Info::modules()` | a copy, at most 8: each module's range and name | `frames::modules`; unused since step 13f (the files are on a disk, [ext2.md](ext2.md)). Step 12: one module per user program; step 13: the ramdisk |
| `memory_map(addr)` | an iterator over the MBI itself, every entry | building the bitmap, so no entry is lost even past 32 |

## Module names

QEMU's `-initrd a,b,c` loads each file as a module, with its path as the module string. `Info`
keeps the name: the last path part, up to the first space, at most 32 bytes
(`target/user/ramdisk.tar` → `ramdisk.tar`). Step 13's `ramdisk::init` found its module by it.

## Tests

| Test | Checks |
|------|--------|
| `the_memory_map_walks_by_the_size_field` | A fake MBI in a buffer on the boot stack; the parser takes physical addresses, so the base and every address written into it are `virt_to_phys` of the buffer: an empty entry skipped, entries of `size` 20 and 24, a `size` 16 entry stops the walk (the map goes on past it, so only the `size` check can stop it) |
| `every_part_of_the_mbi_is_reserved` | The struct, map, command line, loader name, module table, module and its string, ELF headers and the loaded section; the unloaded section not |
| `without_a_memory_map_mem_upper_is_used` | Flags 0x01: one region from 1 MiB |
| `ranges_saturate_and_compare` | `Range::sized` saturates; `overlaps`, `contains` |

The fake MBI is built in place: it holds its own addresses, so it must not move after filling.
