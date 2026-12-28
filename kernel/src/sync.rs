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
