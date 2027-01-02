//! A minimal spin lock.
//!
//! The kernel has globals (the VGA cursor, later the frame allocator and the scheduler) that
//! several code paths touch. A spin lock makes access exclusive: `lock()` loops until it can flip
//! the flag from "free" to "taken", and the returned guard flips it back when dropped.
//!
//! On a single CPU without interrupts (steps 3–6) the lock is never contended. From step 7 an
//! interrupt handler could try to take a lock the interrupted code already holds and spin forever;
//! locks used by handlers must then be taken with interrupts disabled.
//!
//! `swap` compiles to `xchg`, which the 386 already has; no `cmpxchg` is needed.
//!
//! From step 10 the locks of the heap, the frame allocator and the page tables are taken inside
//! [`without_interrupts`]: neither an IRQ handler nor (from step 11) a task switch can then run
//! while one of them is held.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: the lock gives out at most one `&mut T` at a time, so sharing the lock between execution
// contexts is fine as long as `T` itself may move between them.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    /// Wait until the lock is free, then take it.
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        while self.locked.swap(true, Ordering::Acquire) {
            spin_loop();
        }
        SpinLockGuard { lock: self }
    }

    /// Whether someone holds it now (for `debug_assert`s: the answer can change at once).
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }

    /// Take the lock if it is free, without waiting.
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        if self.locked.swap(true, Ordering::Acquire) {
            None
        } else {
            Some(SpinLockGuard { lock: self })
        }
    }
}

/// Memory the CPU itself reads and writes: the GDT, the IDT, the TSSs (step 6).
///
/// These are not ordinary Rust data. The kernel fills them once in `init`, with interrupts off,
/// and from then on the CPU uses them on its own: it sets the busy bit of a TSS descriptor, and
/// saves registers into a TSS on a task switch. A lock would not help, since the CPU does not take
/// it. So access is through a raw pointer, and each use states why it is safe.
pub struct CpuShared<T>(UnsafeCell<T>);

// SAFETY: one CPU; the kernel writes these only while setting them up (interrupts off) and in
// handlers that are the only code running at that moment (the double-fault task).
unsafe impl<T> Sync for CpuShared<T> {}

impl<T> CpuShared<T> {
    pub const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    /// The address the CPU is given (GDTR, IDTR, a TSS descriptor) and the kernel writes through.
    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}

pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard exists only while the lock is held, so no `&mut T` exists elsewhere.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, and `&mut self` makes this the only reference through this guard.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

/// EFLAGS bit 9: interrupts enabled.
const INTERRUPT_FLAG: u32 = 1 << 9;

/// Run `action` with interrupts off, then turn them back on only if they were on before. Nests:
/// an inner call sees IF = 0 and leaves it off.
///
/// EFLAGS goes into a variable, not onto the stack across the call: an `asm!` block must leave ESP
/// as it found it, since the compiler may address locals relative to ESP.
pub fn without_interrupts<T>(action: impl FnOnce() -> T) -> T {
    let flags: u32;
    // SAFETY: `pushfd; pop` leaves ESP unchanged; `cli` only clears IF. No `nomem`: the compiler
    // must not move memory accesses of `action` across it.
    unsafe { asm!("pushfd", "pop {}", "cli", out(reg) flags) };
    let result = action();
    if flags & INTERRUPT_FLAG != 0 {
        // SAFETY: interrupts were on when this was called; this only restores that.
        unsafe { asm!("sti") };
    }
    result
}

/// Whether interrupts are on (EFLAGS.IF).
#[cfg(test)]
pub fn interrupts_enabled() -> bool {
    let flags: u32;
    // SAFETY: as in `without_interrupts`; reads EFLAGS only.
    unsafe { asm!("pushfd", "pop {}", out(reg) flags) };
    flags & INTERRUPT_FLAG != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn without_interrupts_restores_the_interrupt_flag() {
        // Tests run with IF = 0.
        assert!(!interrupts_enabled());
        assert!(!without_interrupts(interrupts_enabled));
        assert!(!interrupts_enabled(), "IF = 0 before: stays 0");
        // SAFETY: the IDT handles every IRQ the PIC lets through; pending ones (timer) run here.
        unsafe { asm!("sti") };
        let inside = without_interrupts(|| (interrupts_enabled(), without_interrupts(interrupts_enabled)));
        let after = interrupts_enabled();
        // SAFETY: back to the state the test harness expects.
        unsafe { asm!("cli") };
        assert_eq!(inside, (false, false), "off inside, nested too");
        assert!(after, "IF = 1 before: back to 1");
    }
}

/// A lock a task sleeps on instead of spinning (step 17): for work that is long and may block,
/// such as a file system operation of many disk sectors. Interrupts stay on while it is held.
///
/// A task that finds it taken waits in a [`WaitQueue`](crate::tasks::WaitQueue) and uses no CPU
/// until the holder lets go. Task 0 (kmain, the tests) never blocks, so it yields in a loop
/// instead; so does a task whose end Ctrl+C asked for (its `wait_until` would return at once).
/// Never take it while a [`SpinLock`] is held or with interrupts off on purpose: the holder must be
/// able to run.
pub struct SleepLock<T> {
    taken: AtomicBool,
    waiters: crate::tasks::WaitQueue,
    value: UnsafeCell<T>,
}

// SAFETY: `taken` makes access exclusive, as in `SpinLock`.
unsafe impl<T: Send> Sync for SleepLock<T> {}

impl<T> SleepLock<T> {
    pub const fn new(value: T) -> Self {
        Self { taken: AtomicBool::new(false), waiters: crate::tasks::WaitQueue::new(), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> SleepLockGuard<'_, T> {
        loop {
            if !self.taken.swap(true, Ordering::Acquire) {
                return SleepLockGuard { lock: self };
            }
            if crate::tasks::current_id() == 0 || crate::tasks::kill_requested() {
                crate::tasks::yield_now();
            } else {
                crate::tasks::wait_until(&self.waiters, || !self.taken.load(Ordering::Acquire));
            }
        }
    }
}

pub struct SleepLockGuard<'a, T> {
    lock: &'a SleepLock<T>,
}

impl<T> Deref for SleepLockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard proves the lock is held.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SleepLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard proves the lock is held.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SleepLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.taken.store(false, Ordering::Release);
        crate::tasks::wake_all(&self.lock.waiters);
    }
}
