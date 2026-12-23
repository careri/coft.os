# Spin lock: `sync.rs`

[`kernel/src/sync.rs`](../../kernel/src/sync.rs) provides `SpinLock<T>`, which guards the
kernel's global state (from step 3: the screen writer and the serial port).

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
| A panic while a lock is held | The holder never releases it | Handled in the panic path with `try_lock` |

The crate `spin` offers the same thing. This one is written out because it is small and shows how
a lock is built from one atomic instruction.
