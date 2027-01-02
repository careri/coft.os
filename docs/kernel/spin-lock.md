# Spin lock: `sync.rs`

[`kernel/src/sync.rs`](../../kernel/src/sync.rs) provides `SpinLock<T>`, which guards the
kernel's global state (from step 3: the screen writer and the serial port), and, from step 17,
`SleepLock<T>`, whose waiters sleep ([below](#sleeplock-step-17)).

## Why globals need a lock

Rust only allows a `static` to be shared if it is `Sync`. A plain `static mut WRITER` would need
`unsafe` at every use, with nothing stopping two code paths from changing it at once. A lock makes
the access exclusive and lets the compiler check the rest.

## How it works

```mermaid
flowchart LR
    lock["lock()"] --> swap{"locked.swap(true)<br/>was it false?"}
    swap -->|"yes: we took it"| guard["SpinLockGuard<br/>(gives &mut T)"]
    swap -->|"no: someone holds it"| spin["spin_loop()"] --> swap
    guard -->|"dropped"| release["locked.store(false)"]
```

| Part | Detail |
|------|--------|
| `locked: AtomicBool` | `false` = free, `true` = taken |
| `value: UnsafeCell<T>` | The protected data. `UnsafeCell` is how Rust allows changing data behind a shared reference |
| `lock()` | Swaps in `true` until the old value was `false`. On x86, `swap` is one `xchg` instruction, which is atomic and exists since the 386 |
| `try_lock()` | One attempt; `None` if taken. The panic handler uses it so it never waits (see [console.md](console.md)) |
| `SpinLockGuard` | Gives `&T` / `&mut T` through `Deref`/`DerefMut`, and releases the lock in `Drop`, so it can't be forgotten |
| `Ordering::Acquire` / `Release` | Memory written while holding the lock is visible to the next holder |
| `unsafe impl Sync` | The promise that makes a `static SpinLock<T>` legal: only one guard exists at a time |

## Limits

| Situation | What happens | When it matters |
|-----------|--------------|-----------------|
| One CPU, no interrupts | The lock is never contended | Steps 3–6 |
| An interrupt handler takes a lock the interrupted code holds | The handler spins forever: the holder can't run until the handler returns | From step 7. Fix: take such locks with interrupts disabled |
| A task switch while a lock is held, then the next task takes it | With IF = 1 the waiter spins until the next tick switches back to the holder: at most one slice lost. With IF = 0 it waits forever | From step 11. The scheduler, heap, `frames` and `paging` locks are taken with interrupts off, so no switch happens while they are held. Rule: never wait for a plain lock with interrupts off unless every holder has them off too ([tasks.md](tasks.md#locks-and-tasks)) |
| A panic while a lock is held | The holder never releases it | Handled in the panic path with `try_lock` |

## `SleepLock` (step 17)

A lock for long operations: a file system call may move 30 sectors through the ATA ports. A task
that finds it taken sleeps on a `WaitQueue` ([tasks.md](tasks.md#blocking-step-13)) instead of
spinning, and interrupts stay on, so the timer and keyboard keep working. It guards ext2 (`FS`,
[ext2.md](ext2.md#write-order-and-the-lock)).

| Part | Detail |
|------|--------|
| `taken: AtomicBool` | As `SpinLock`'s `locked` |
| `waiters: WaitQueue` | The tasks sleeping until it is free |
| `lock()` | Swap in `true`; taken: `wait_until(waiters, free)`, then try again (another task may have got it first) |
| Task 0 | Never blocks (it runs when nothing else can), so it `yield_now`s in a loop instead. Kernel tests run as task 0 |
| A task asked to end (Ctrl+C) | `wait_until` returns at once for it, so it `yield_now`s too: it must still get the lock to finish its operation, and it ends only on the way back to ring 3 |
| Drop | `taken` = false, then `wake_all(waiters)` |

| Rule | Why |
|------|-----|
| Never taken with a spin lock held or interrupts off | Sleeping needs a task switch |
| Never held across a return to ring 3 | A program killed there would keep it forever |

## `without_interrupts`

`sync::without_interrupts(f)` (step 10) runs `f` with interrupts off and turns them back on only if
they were on before, so it nests:

```rust
let flags: u32;
asm!("pushfd", "pop {}", "cli", out(reg) flags); // EFLAGS into a register, ESP unchanged
let result = f();
if flags & (1 << 9) != 0 { asm!("sti") }        // IF was set: set it again
```

EFLAGS goes into a variable, not onto the stack for the length of `f`: an `asm!` block must leave
ESP as it found it, because the compiler may address locals relative to ESP. Used by the heap,
`frames` and `paging` for their locks ([heap.md](heap.md#locking-interrupts-off)).

The crate `spin` offers the same thing. This one is written out because it is small and shows how
a lock is built from one atomic instruction.
