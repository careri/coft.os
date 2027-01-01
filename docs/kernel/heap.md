# Kernel heap: `heap.rs`

[`kernel/src/heap.rs`](../../kernel/src/heap.rs) (step 10) gives the kernel `Box`, `Vec`, `String`,
`format!` and the rest of Rust's `alloc` crate. Frames ([frames.md](frames.md)) come in 4 KiB
pieces; the heap cuts pages into pieces of any size.

| Term | Meaning |
|------|---------|
| `GlobalAlloc` | The trait the `alloc` crate calls for every allocation; one static marked `#[global_allocator]` |
| `Layout` | Size and alignment of one request |
| bump allocator | Hands out memory by moving one pointer forward |
| free list | Linked list of free blocks; each block holds its own size and the next pointer |
| first fit | Take the first free block that is big enough |
| coalesce | Merge a freed block with free neighbours |

## Where it lives

```
 0xFFFFFFFF ┌──────────────────────────────┐
            │ task stacks (step 11)        │
 0xF1000000 ├──────────────────────────────┤  START + LIMIT
            │ not mapped yet               │  a write past the mapped end is a page fault
            ├──────────────────────────────┤  mapped end (grows up, whole pages)
            │ mapped heap pages            │  64 KiB at boot
 0xF0000000 ├──────────────────────────────┤  START
            │ direct map (at most 768 MiB) │  paging.md
 0xC0000000 └──────────────────────────────┘
```

| Constant | Value | Why |
|----------|-------|-----|
| `START` | 0xF0000000 | The first address the direct map can never reach (it stops at 768 MiB) |
| `LIMIT` | 16 MiB | Four page tables; plenty until user programs |
| `INITIAL` | 64 KiB | Mapped by `heap::init` |

`heap::init`, called by `kmain` after `paging::init`:

1. `paging::reserve_tables(START, START + LIMIT)` allocates the four page tables now. The kernel's
   page directory entries for the heap then never change, so step 12 can copy the kernel half into
   each process's page directory once.
2. Maps the first 64 KiB (`frames::alloc` + `paging::map`, writable, ring 0 only) and gives them to
   the free list.

Boot line: `heap: 64 KiB mapped at 0xf0000000, limit 16 MiB`.

## The free list

Every free block keeps a node in its own first 8 bytes. The list is sorted by address.

```mermaid
flowchart LR
    head["head"] --> a["free block<br/>size 48 | next"]
    a --> b["free block<br/>size 4096 | next"]
    b --> c["free block<br/>size 512 | next = null"]
```

**The rule:** every block starts on a multiple of 8 and is a multiple of 8 long. A request's
alignment becomes at least 8 and its size is rounded up to 8 (`free_list::rounded`), both in `alloc`
and in `dealloc`. So any gap left over is 0 or at least 8 bytes, and can hold a node.

**`alloc`** walks the list and takes the first block with room for an aligned start. The block
splits into up to three parts:

```
 before:  |<------------------ free block ------------------>|
 after:   | front gap (free) | allocation | rest (free)      |
          start            begin        begin+size          end
```

The front gap stays in the old node; the rest gets a new node. Used blocks have no header: Rust
passes the same `Layout` to `dealloc`, so the size is known again.

**`dealloc`** puts the block back at its sorted place and merges it with the block before and the
block after if they touch:

```
 free A, C, then B:   [A free][B used][C free + rest]  →  [A + B + C + rest: one block]
```

Without merging, a heap that hands out and frees many sizes splits into pieces too small to use.

**Growth.** When no block fits, the heap maps more pages at its end and frees them into the list,
where they merge with a free block just before them, then tries once more. It grows by the rounded
size, or by size + alignment if the alignment is above a page. Pages are never given back. If the
16 MiB window or the frames run out, `alloc` returns null and the `alloc` crate panics with
`memory allocation of N bytes failed`. Frames mapped before running out stay in the free list
(not tested: the real frame allocator would have to run out).

## The bump allocator

[`heap/bump.rs`](../../kernel/src/heap/bump.rs) is the simplest heap there is, kept with its tests
as a first picture. It is not the kernel's allocator.

| Part | Does |
|------|------|
| `next` | Moves forward by each request, aligned first |
| `dealloc` | Frees nothing: only counts; when every allocation is freed, `next` goes back to the start |
| Weakness | One long-lived allocation keeps everything after it in use |

## Locking: interrupts off

`GlobalAlloc` takes `&self`, so the heap sits behind a `SpinLock` ([spin-lock.md](spin-lock.md)).
A spin lock alone can deadlock: an IRQ handler that allocates while the interrupted code holds the
lock spins forever, and so would a task switched in while another task holds it (step 11).

So the heap's lock, and the locks of `frames` and `paging`, are taken inside
`sync::without_interrupts`. It saves EFLAGS, runs `cli`, and afterwards runs `sti` only if
interrupts were on before, so it nests. No lock order problem: `frames` and `paging` never allocate.

| Rule | Why |
|------|-----|
| IRQ handlers do not allocate | Not needed today, and slow with interrupts off; it would still be safe |
| Growth keeps interrupts off | A large growth (1 MiB: 256 pages) takes a while; COM1 has no FIFO, so input bytes arriving then can be lost |
| Heap before `heap::init` | Every allocation fails, and the `alloc` crate panics |

## `mem` command

The last line of `mem` ([command-line.md](command-line.md)):
`heap: 64 KiB mapped, 0 bytes used, 1 free blocks, largest 65536 bytes`.

## Tests

| Test | Checks |
|------|--------|
| `bump_results_are_aligned_and_do_not_overlap` | Aligned, in order, null when the rest is too small |
| `bump_space_comes_back_when_everything_is_freed` | No reuse while one is live; back to the start after the last |
| `free_list_alignment` | Align 1, 8, 16, 4096 give aligned pointers |
| `free_list_reuse` | Free, then the same size again: the same address |
| `free_list_coalesce` | Free A, C, B: one block again |
| `free_list_split` | A small request leaves the rest as one block; an aligned one leaves a front gap |
| `free_list_full` | Too big, or not alignable: null, and the list is unchanged; exactly the whole block works |
| `free_list_pattern` | 200 requests of pseudo-random sizes and alignments, each filled with its own byte and checked before it is freed (no overlap); one block at the end |
| `heap_box_vec_string` | `Box`, `Vec::with_capacity(10000)`, `String`, `format!`; the box is in the heap window |
| `heap_grows` | A 1 MiB `Vec`: more pages mapped, exactly that many frames taken, the new pages translate, nothing past the end; one free block of at least 1 MiB after the drop |
| `heap_grows_for_an_alignment_above_a_page` | A request bigger than the largest free block, aligned to 8192: the heap grows by size + alignment, and the pointer is aligned and mapped |
| `heap_too_big_fails` | More than 16 MiB: the allocator returns null |
| `sync::without_interrupts_restores_the_interrupt_flag` | IF = 0 stays 0; IF = 1 is off inside (nested too) and on again after (the test runs `sti`, pending IRQs run) |

The free-list tests run on a static 64 KiB buffer, not the real heap. Boot cost: `heap::init` is
about 77 000 instructions in the debug build (four page tables cleared, 16 pages mapped).
