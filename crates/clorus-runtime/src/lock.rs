//! A spin lock, for the runtime's short critical sections: a load and a
//! reference count, or one collection edit. Uncontended, it is one
//! compare-and-swap to take and one store to give back, where a pthread
//! mutex costs a call into the system each way. Contended, it spins
//! briefly and then yields the thread, so a long wait does not burn a core.
//! It is not poisoned by a panic: the runtime's values stay consistent at
//! every point a panic could occur.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

// The lock gives one thread at a time access to the value.
unsafe impl<T: Send> Send for SpinLock<T> {}
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub(crate) const fn new(value: T) -> Self {
        SpinLock { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub(crate) fn lock(&self) -> SpinGuard<'_, T> {
        let mut spins = 0u32;
        while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            // Wait reading, not writing, so waiters don't fight over the
            // cache line, and stop spinning once the wait is long.
            while self.locked.load(Ordering::Relaxed) {
                if spins < 64 {
                    std::hint::spin_loop();
                    spins += 1;
                } else {
                    std::thread::yield_now();
                }
            }
        }
        SpinGuard { lock: self }
    }

    /// The value, for the lock's only owner.
    pub(crate) fn get_mut(&mut self) -> &mut T {
        self.value.get_mut()
    }
}

pub(crate) struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // The guard holds the lock.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

/// A place holding one value that threads read and replace: a var's
/// root, a volatile. A value that is never freed (a long held in its
/// pointer, a literal, a top-level function) is read with one load, as the
/// JVM reads a field; another is read and retained under the lock that
/// replacing it takes, so it cannot be freed in between. Whether the value
/// is never freed is decided by the writer, which knows it is alive, and
/// kept in a spare bit of a box's stored pointer (boxes are 8-aligned; a
/// held long, whose lowest bit is set, needs no marker and keeps every
/// bit): a reader looks at nothing but the pointer, so it never touches a
/// value that may have been freed.
pub(crate) struct ValueSlot {
    value: std::sync::atomic::AtomicPtr<crate::value::Value>,
    lock: SpinLock<()>,
}

/// The bit of a stored pointer that says its value is never freed.
const NEVER_FREED: usize = 2;

impl ValueSlot {
    /// A slot holding `value`, whose reference it takes.
    pub(crate) fn new(value: *mut crate::value::Value) -> Self {
        ValueSlot { value: std::sync::atomic::AtomicPtr::new(Self::stored(value)), lock: SpinLock::new(()) }
    }

    fn stored(value: *mut crate::value::Value) -> *mut crate::value::Value {
        if !crate::value::is_immediate(value) && crate::value::never_freed(value) {
            (value as usize | NEVER_FREED) as *mut crate::value::Value
        } else {
            value
        }
    }

    /// The value a stored pointer holds. A held long is its own pointer,
    /// all of whose bits are its number, so only a box's marker is cleared.
    fn value_of(stored: *mut crate::value::Value) -> *mut crate::value::Value {
        if crate::value::is_immediate(stored) {
            stored
        } else {
            (stored as usize & !NEVER_FREED) as *mut crate::value::Value
        }
    }

    fn is_never_freed(stored: *mut crate::value::Value) -> bool {
        stored.is_null() || crate::value::is_immediate(stored) || stored as usize & NEVER_FREED != 0
    }

    /// The value, retained for the caller (null when there is none).
    pub(crate) fn get_owned(&self) -> *mut crate::value::Value {
        let stored = self.value.load(Ordering::Acquire);
        if Self::is_never_freed(stored) {
            return Self::value_of(stored);
        }
        let _held = self.lock.lock();
        let value = Self::value_of(self.value.load(Ordering::Acquire));
        unsafe { crate::value::clorus_retain(value) };
        value
    }

    /// The value, borrowed: only to test it, as for null.
    pub(crate) fn peek(&self) -> *mut crate::value::Value {
        Self::value_of(self.value.load(Ordering::Acquire))
    }

    /// Makes `value` the value, taking its reference; returns the old one,
    /// whose reference the caller now holds.
    pub(crate) fn replace(&self, value: *mut crate::value::Value) -> *mut crate::value::Value {
        let stored = Self::stored(value);
        let _held = self.lock.lock();
        Self::value_of(self.value.swap(stored, Ordering::AcqRel))
    }

    /// The value, for the slot's only owner (dropping it).
    pub(crate) fn get_mut(&mut self) -> *mut crate::value::Value {
        Self::value_of(*self.value.get_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::SpinLock;
    use std::sync::Arc;

    #[test]
    fn excludes_other_threads() {
        let lock = Arc::new(SpinLock::new(0u64));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let lock = Arc::clone(&lock);
                std::thread::spawn(move || {
                    for _ in 0..100_000 {
                        *lock.lock() += 1;
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(*lock.lock(), 800_000);
    }
}

#[cfg(test)]
mod value_slot_tests {
    use super::ValueSlot;
    use crate::value::{clorus_release, long_of, Value};

    #[test]
    fn a_held_long_keeps_every_bit() {
        // Longs whose low bits include the marker's bit read back exactly.
        for n in [0, 1, 2, 3, 5, 6, 7, -1, -2, -6, i64::MAX >> 1, i64::MIN >> 1] {
            let slot = ValueSlot::new(Value::long(n));
            assert_eq!(unsafe { long_of(slot.get_owned()) }, n);
            assert_eq!(unsafe { long_of(slot.peek()) }, n);
            let old = slot.replace(Value::long(n ^ 2));
            assert_eq!(unsafe { long_of(old) }, n);
            assert_eq!(unsafe { long_of(slot.get_owned()) }, n ^ 2);
        }
    }

    #[test]
    fn a_counted_value_is_retained_for_its_reader() {
        let v = Value::string("counted");
        let mut slot = ValueSlot::new(v);
        let read = slot.get_owned();
        assert_eq!(read, v);
        assert_eq!(unsafe { crate::value::clorus_refcount(v) }, 2);
        unsafe { clorus_release(read) };
        let old = slot.replace(std::ptr::null_mut());
        assert_eq!(old, v);
        unsafe { clorus_release(old) };
        assert!(slot.get_mut().is_null());
    }
}
