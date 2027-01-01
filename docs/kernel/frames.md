# The frame allocator: `frames.rs`

[`kernel/src/frames.rs`](../../kernel/src/frames.rs) hands out and takes back *frames*: 4 KiB
blocks of physical RAM (step 8). Page tables (step 9), the heap (step 10), task stacks (step 11)
and user pages (steps 12, 13) are built from them. Frames can lie anywhere in free RAM; from step 9
paging makes scattered frames look contiguous to whoever uses them.

| Abbreviation | Meaning |
|--------------|---------|
| frame | 4 KiB of physical memory, 4 KiB aligned; a page (step 9) maps to one |
| MBI | Multiboot information structure ([multiboot.md](multiboot.md)) |

## Two bitmaps

One bit per frame, 32 frames per 32-bit value:

| Bitmap | 1 means | Written |
|--------|---------|---------|
| `used` | allocated, or never free | `build`, `alloc`, `free` |
| `usable` | may ever be handed out | once, in `build` |

`free` needs both bits set, so freeing a reserved frame, a frame with no RAM behind it, or a frame
twice returns `Err` (`NotUsable`, `AlreadyFree`); the global `frames::free` panics on it.

The arrays are static, sized for 4 GiB (32768 32-bit values, 128 KiB each, in `.bss`), but `build` uses
only the values up to the highest available frame below 4 GiB: 256 of them for 32 MiB. Frames past them count as
used. So building stays short (the boot recording barely grows) and needs no memory before there
is an allocator.

## Building: "used wins"

| # | Pass | Effect |
|---|------|--------|
| 1 | Every bit of `used` set | Nothing is free unless the map says so |
| 2 | Each available entry: the frames fully inside cleared | Partial frames at an unaligned edge stay used |
| 3 | Each other entry: every frame it touches set | An overlap with an available entry stays reserved |
| 4 | Each reserved range: every frame it touches set | See below |
| 5 | `usable` = not `used` | Written once |

Bits are set and cleared 32 at a time (one 32-bit value) where possible (`fill`). Entries above 4 GiB are clipped:
a 32-bit kernel without PAE cannot reach them.

| Reserved range | Why |
|----------------|-----|
| 0 – 1 MiB | BIOS data, VGA memory, ROMs, and the MBI with its map (QEMU: 0x9000–0x95FF, inside an "available" entry) |
| `__boot_start` – `__kernel_end` − 0xC0000000 | The kernel image, physical: the low `.multiboot`/`.boot`, then the high sections with `.bss` (guard page, boot stack, boot page tables, these bitmaps). `kernel_range()` is the one place that converts the high symbol |
| 768 MiB – 4 GiB | RAM the direct map does not cover ([paging.md](paging.md)): the kernel could not reach those frames |
| The MBI's own parts | The struct, the map, strings, ELF sections, modules ([multiboot.md](multiboot.md)) |

Frame 0 is below 1 MiB, so never handed out.

## Allocating

`alloc()` scans from `next` (no free frame below that value) for a 32-bit value that is not all ones and
takes its lowest clear bit: lowest address first. `free()` moves `next` back if needed. Frames are
not zeroed; the caller does that where it matters (page tables).

| Function | Gives |
|----------|-------|
| `frames::init(mbi)` | Builds the allocator; `kmain`, once, before the tests |
| `frames::alloc()` | `Option<Frame>`; `None` when memory is full |
| `frames::free(frame)` | Panics on a bad free |
| `frames::counts()` | (free, total); total = frames with `usable` set |
| `frames::available_end()` | End of the highest available frame below 4 GiB: where `paging::init` ends the direct map |
| (all public functions) | Take the lock with interrupts off (`sync::without_interrupts`, [heap.md](heap.md#locking-interrupts-off)) |
| `frames::summary(out)` | `frames: 7739 free of 7769 (30 MiB usable)` (the boot line; 30 frames already used: 9 for the kernel page directory and tables, 20 for the heap's 4 page tables and first 16 pages, 1 for the task stack window's page table) |
| `frames::report(out)` | The summary and the memory map: the `mem` command ([command-line.md](command-line.md)) |

Under QEMU `-m 32M`: 7904 available frames above 1 MiB, minus the kernel image (about 500 KiB,
most of it the two bitmaps) and the strings after it: 7769. `paging::init` then takes 9, `heap::init` 20, `tasks::init` 1.

The allocator is behind a `SpinLock` and never used from an interrupt handler. Task stacks
(step 11) are its first user that gives frames back. From step 9 not
from an exception handler either: a page-fault handler that allocates could interrupt code holding
the lock.

## Tests

| Test | Checks |
|------|--------|
| `the_bitmap_keeps_reserved_frames_and_partial_frames_out` | A fake map of 128 frames: overlap → reserved; a partial frame not free; 3 values used, not 8 |
| `frames_come_lowest_first_until_none_are_left` | Lowest first, then `None`; a freed frame comes back |
| `a_bad_free_is_refused` | Double free, a frame in a reserved entry, in a reserved range, past the values in use |
| `fill_handles_partial_and_whole_words` | Bit ranges across the edges of the 32-bit values |
| `the_real_allocator_never_returns_a_reserved_frame` | The real allocator: every frame taken, each checked against every reserved range and lying inside an available entry; then all given back. The list of taken frames lives in the frames themselves (each holds the previous one's address, written through the direct map), so it needs no memory and proves every frame is writable RAM |
