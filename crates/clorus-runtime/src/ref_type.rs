//! Refs, as Clojure's: references changed only inside a transaction
//! (`dosync`), all of a transaction's changes made at once or not at all.
//!
//! A ref holds its committed value and a version, which each commit
//! increments. A transaction (crate::transaction) records the version of
//! each ref it reads and stages what it writes; its commit checks that no
//! ref it read has changed since, then writes every ref it changed.
//!
//! ```clojure
//! (def from (ref 1000))
//! (def to (ref 500))
//! (dosync
//!   (alter from - 100)
//!   (alter to + 100))
//! ```

use crate::value::release_all;
use crate::transaction as tx;
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

pub struct ClorusRef {
    /// The committed value and its version.
    value: Box<Mutex<RefValue>>,
    /// Its validator and watches.
    pub(crate) reference: crate::reference::Reference,
    /// `ref-min-history` and `ref-max-history`. (Clorus keeps no history
    /// of past values: a transaction that conflicts runs again.)
    min_history: AtomicI64,
    max_history: AtomicI64,
}

/// A ref's committed value (owned) and its version.
pub struct RefValue {
    pub value: *mut Value,
    pub version: u64,
}

// The value is only touched under the mutex; reference counts are atomic.
unsafe impl Send for RefValue {}

impl ClorusRef {
    /// A ref of `initial` (borrowed).
    pub(crate) fn new(initial: *mut Value) -> Self {
        let initial = if initial.is_null() { Value::nil() } else {
            unsafe { clorus_retain(initial) };
            initial
        };
        ClorusRef {
            value: Box::new(Mutex::new(RefValue { value: initial, version: 0 })),
            reference: Default::default(),
            min_history: AtomicI64::new(0),
            max_history: AtomicI64::new(10),
        }
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, RefValue> {
        self.value.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The committed value, owned.
    pub fn deref(&self) -> *mut Value {
        self.snapshot().0
    }

    /// The committed value (owned) and its version, read together; from
    /// the commit holding it locked, when this thread is committing it.
    /// Retained under the lock, so a commit on another thread cannot free
    /// it between the read and the retain.
    pub(crate) fn snapshot(&self) -> (*mut Value, u64) {
        if let Some((value, version)) = tx::held(self.id()) {
            unsafe { clorus_retain(value) };
            return (value, version);
        }
        let guard = self.lock();
        unsafe { clorus_retain(guard.value) };
        (guard.value, guard.version)
    }

    /// Makes `new_value` (borrowed) the committed value, a new version;
    /// returns the old value, owned. For tests, which commit around a
    /// transaction to make it conflict.
    #[cfg(test)]
    pub(crate) fn set_versioned(&self, new_value: *mut Value) -> *mut Value {
        let mut guard = self.lock();
        unsafe { clorus_retain(new_value) };
        guard.version += 1;
        std::mem::replace(&mut guard.value, new_value)
    }

    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// What a transaction knows this ref by: the address of its lock.
    pub fn id(&self) -> usize {
        &*self.value as *const Mutex<RefValue> as usize
    }
}

impl Drop for ClorusRef {
    fn drop(&mut self) {
        unsafe { clorus_release(self.lock().value) };
    }
}

/// The ref `val` is (borrowed), or the cast error to raise.
pub(crate) unsafe fn ref_of<'a>(val: *mut Value) -> Result<&'a ClorusRef, *mut Value> {
    if val.is_null() || crate::value::tag_of(val) != ValueTag::Ref {
        return Err(crate::protocols::cast_error(val, "clojure.lang.Ref"));
    }
    Ok(&*((*val).as_ptr() as *const ClorusRef))
}

/// The error of a ref changed outside a transaction.
fn no_transaction() -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalState, "No transaction running")
}

/// `(f value args...)` (all borrowed): the result, or its exception.
unsafe fn apply(f: *mut Value, value: *mut Value, args: &[*mut Value]) -> Result<*mut Value, *mut Value> {
    let mut call = Vec::with_capacity(args.len() + 1);
    call.push(value);
    call.extend_from_slice(args);
    let result = crate::function::clorus_function_call(f, call.as_ptr(), call.len() as i32);
    if crate::error::is_exception(result) {
        Err(result)
    } else {
        Ok(result)
    }
}

/// The items of `args`, a seqable (nil for none), owned.
unsafe fn items(args: *mut Value) -> Result<Vec<*mut Value>, *mut Value> {
    crate::function::realize_items(args)
}

// ============================================================================
// FFI
// ============================================================================

/// `(ref x)`: a ref of `x`. Borrows it.
///
/// # Safety
///
/// `initial` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ref(initial: *mut Value) -> *mut Value {
    let r = Box::new(ClorusRef::new(initial));
    Value::from_ptr(ValueTag::Ref, Box::into_raw(r) as *mut u8)
}

/// `@ref`: in a transaction, the value it has there (what it wrote, or
/// the committed value, its version recorded); else the committed value.
///
/// # Safety
///
/// `ref_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ref_deref(ref_val: *mut Value) -> *mut Value {
    unsafe {
        match ref_of(ref_val) {
            Ok(r) => tx::read(ref_val, r).unwrap_or_else(|| r.deref()),
            Err(e) => e,
        }
    }
}

/// `(ref-set ref x)` in a transaction: returns x. Borrows both.
///
/// # Safety
///
/// `ref_val` and `new_value` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ref_set(ref_val: *mut Value, new_value: *mut Value) -> *mut Value {
    unsafe {
        let r = match ref_of(ref_val) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if !tx::running() {
            return no_transaction();
        }
        if let Err(e) = tx::write(ref_val, r, new_value) {
            return e;
        }
        clorus_retain(new_value);
        new_value
    }
}

/// `(alter ref f & args)` in a transaction: the ref becomes
/// `(f value args...)`, which it returns. Borrows its arguments.
///
/// # Safety
///
/// `ref_val`, `f` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_alter(ref_val: *mut Value, f: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let r = match ref_of(ref_val) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if !tx::running() {
            return no_transaction();
        }
        let args = match items(args) {
            Ok(args) => args,
            Err(e) => return e,
        };
        let current = clorus_ref_deref(ref_val);
        let result = apply(f, current, &args);
        clorus_release(current);
        release_all(args);
        let new_value = match result {
            Ok(v) => v,
            Err(e) => return e,
        };
        match tx::write(ref_val, r, new_value) {
            Ok(()) => new_value,
            Err(e) => {
                clorus_release(new_value);
                e
            }
        }
    }
}

/// `(commute ref f & args)` in a transaction: the ref becomes
/// `(f value args...)` here, and at commit `f` is applied again to the
/// value committed by then, so concurrent commutes never conflict.
/// Returns the value here. Borrows its arguments.
///
/// # Safety
///
/// `ref_val`, `f` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_commute(ref_val: *mut Value, f: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let r = match ref_of(ref_val) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if !tx::running() {
            return no_transaction();
        }
        let args = match items(args) {
            Ok(args) => args,
            Err(e) => return e,
        };
        let current = tx::value_for_commute(ref_val, r);
        let result = apply(f, current, &args);
        clorus_release(current);
        let new_value = match result {
            Ok(v) => v,
            Err(e) => {
                release_all(args);
                return e;
            }
        };
        tx::commute(ref_val, r, f, args, new_value);
        new_value
    }
}

/// `(ensure ref)` in a transaction: its value there, and no other
/// transaction may change it before this one commits.
///
/// # Safety
///
/// `ref_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ensure(ref_val: *mut Value) -> *mut Value {
    unsafe {
        if let Err(e) = ref_of(ref_val) {
            return e;
        }
        if !tx::running() {
            return no_transaction();
        }
        clorus_ref_deref(ref_val)
    }
}

/// `(ref-min-history ref)` and `(ref-max-history ref)` (max true): the
/// setting, when `n` is nil; else it becomes `n`, and the ref is returned.
///
/// # Safety
///
/// `ref_val`, `max` and `n` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ref_history(ref_val: *mut Value, max: *mut Value, n: *mut Value) -> *mut Value {
    unsafe {
        let r = match ref_of(ref_val) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let setting = if crate::value::clorus_is_truthy(max) != 0 { &r.max_history } else { &r.min_history };
        if n.is_null() || crate::value::tag_of(n) == ValueTag::Nil {
            return Value::long(setting.load(Ordering::Relaxed));
        }
        if crate::value::tag_of(n) != ValueTag::Long {
            return crate::protocols::cast_error(n, "java.lang.Number");
        }
        setting.store(crate::value::long_of(n), Ordering::Relaxed);
        clorus_retain(ref_val);
        ref_val
    }
}

/// `(ref-history-count ref)`: how many past values it keeps, always 0
/// (see `ClorusRef::min_history`).
///
/// # Safety
///
/// `ref_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ref_history_count(ref_val: *mut Value) -> *mut Value {
    unsafe {
        match ref_of(ref_val) {
            Ok(_) => Value::long(0),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_holds_its_value_and_counts_versions() {
        unsafe {
            let initial = Value::double(10.0);
            let ref_val = clorus_ref(initial);
            clorus_release(initial);
            let r = ref_of(ref_val).unwrap();
            let value = clorus_ref_deref(ref_val);
            assert_eq!((*value).as_double(), 10.0);
            clorus_release(value);
            assert_eq!(r.version(), 0);
            let new_value = Value::double(20.0);
            clorus_release(r.set_versioned(new_value));
            clorus_release(new_value);
            assert_eq!(r.version(), 1);
            clorus_release(ref_val);
        }
    }

    #[test]
    fn deref_of_a_non_ref_is_the_cast_error() {
        let num = Value::double(99.0);
        let result = unsafe { clorus_ref_deref(num) };
        assert!(crate::error::is_exception(result));
        unsafe { clorus_release(result) };
        unsafe { clorus_release(num) };
    }

    #[test]
    fn changes_need_a_transaction() {
        let ref_val = unsafe { clorus_ref(Value::nil()) };
        let one = Value::long(1);
        let result = unsafe { clorus_ref_set(ref_val, one) };
        assert!(crate::error::is_exception(result));
        unsafe { clorus_release(result) };
        unsafe { clorus_release(one) };
        unsafe { clorus_release(ref_val) };
    }
}
