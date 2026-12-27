# Stack depth from the code (`tools/viz/stackdelta.py`)

Step out ([server.md](server.md)) needs the return address of the function the CPU is in. At a
function's entry ESP points at it; after that the function pushes registers and makes room for
locals, so the return address is at ESP + *delta*, where *delta* is how many bytes the function has
pushed since its entry. The live view has no record of what ran, so *delta* is worked out from the
function's code alone.

```sh
tools/viz/stackdelta.py kernel::kmain        # delta at each instruction (or why it is unknown)
```

```mermaid
flowchart LR
    E["entry: delta 0<br/>ESP → return address"] --> S["sub esp,0x48<br/>delta 72"]
    S --> C["call ...<br/>delta 72 (the callee returns)"]
    C --> R["add esp,0x48 → 0, ret"]
```

## How

The pass follows the control flow inside the function from its entry, fall-through and jumps
within the function, and keeps the delta at each instruction.

| Instruction | Delta |
|-------------|-------|
| `push X` / `pop X` | +4 / −4 (±2 for a 16-bit operand) |
| `pushf`, `popf`; `pushad`, `popad` | ±4; ±32 |
| `sub esp, N` / `add esp, N` | +N / −N |
| `mov ebp, esp`, then `mov esp, ebp` or `leave` | back to the delta at `mov ebp, esp` (`leave` also pops EBP) |
| `call` | 0, or −N when the callee ends with `ret N`: i386 functions that return a struct pop their hidden result pointer (44 such `ret 4` in the kernel) |
| `ret`, `jmp` out of the function (a tail call), `ud2`, `int3` | The path ends |
| `jmp eax`, `jmp [table]` | A jump table: code no path reaches gets the delta at that `jmp`, if all such jumps in the function agree |
| Any other write to ESP (`mov esp, …`, `and esp, …`, `lea esp, …`, `xchg`, `pop esp`, `enter`) | Unknown |

Also unknown: two paths that reach an instruction with different deltas, and code no path reaches
(dead code in the debug build). Unknown means Step out is refused with the reason.

## Checks

| Check | Result on the debug kernel |
|-------|----------------------------|
| Instructions with a known delta | 16 741 of 16 769. Unknown: `_start` (it sets ESP), and 19 dead instructions in 6 core functions |
| Every reached `ret` is at delta 0 | Yes: a cross-check of the rules, including the `ret N` callees (a test) |

Step out also checks the value it reads: it must be the address right after a `call` in the kernel,
else Step out is refused. That catches `_start` (called by the bootloader) and a wrong delta.

## Tests

`tools/viz/test_stackdelta.py` (17 tests): push/pop/sub/add, 16-bit push, flags and `pushad`,
frame pointer with `leave` and `mov esp, ebp`, other writes to ESP, reads of ESP, a balanced call
and a `ret 4` callee, branches that agree and disagree, a loop, a tail jump, a jump table,
unreached code; with a kernel build, every `ret` at 0 and `kmain` at 0x48.

## Limits

| Limit | Effect |
|-------|--------|
| Indirect calls count as balanced | A `ret N` callee behind a function pointer would give a wrong delta; the return-address check refuses most of those |
| Recursion | The breakpoint at the return address can be hit by a deeper call of the same function first |
