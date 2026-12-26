//! What atoms, refs, agents and vars share, as Clojure's `ARef` does: a
//! validator, checked against each new value before it is set, and
//! watches, called with the old and new value after each change.
//!
//! Each reference type embeds a `Reference`; `reference_of` finds it in a
//! value. Unused, it costs one atomic load per change: the validator and
//! the watches are only locked once one has been set.

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// An owned reference to a value, released when dropped. It may move
/// between threads: value reference counts are atomic.
pub(crate) struct Owned(*mut Value);

unsafe impl Send for Owned {}

impl Owned {
    /// Retains `val` (borrowed).
    pub(crate) unsafe fn new(val: *mut Value) -> Owned {
        if !val.is_null() {
            unsafe { clorus_retain(val) };
        }
        Owned(val)
    }

    /// Takes `val`, already owned.
    pub(crate) fn take(val: *mut Value) -> Owned {
        Owned(val)
    }

    /// The value, borrowed.
    pub(crate) fn get(&self) -> *mut Value {
        self.0
    }

    /// The value, given up owned.
    pub(crate) fn into_raw(self) -> *mut Value {
        let val = self.0;
        std::mem::forget(self);
        val
    }
}

impl Clone for Owned {
    fn clone(&self) -> Owned {
        unsafe { Owned::new(self.0) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { clorus_release(self.0) };
        }
    }
}

#[derive(Default)]
pub struct Reference {
    /// Whether a validator or a watch has ever been set: until then a
    /// change takes no lock here.
    used: AtomicBool,
    validator: Mutex<Option<Owned>>,
    /// Key and function of each watch, in the order they were added; a key
    /// added again replaces its function.
    watches: Mutex<Vec<(Owned, Owned)>>,
}

impl Reference {
    fn validator(&self) -> Option<Owned> {
        if !self.used.load(Ordering::Acquire) {
            return None;
        }
        self.validator.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Checks `new` (borrowed) against the validator: Ok when there is none
    /// or it returns true; the exception it throws, or `:illegal-state`
    /// "Invalid reference state" when it returns false or nil.
    pub(crate) unsafe fn validate(&self, new: *mut Value) -> Result<(), *mut Value> {
        match self.validator() {
            None => Ok(()),
            Some(validator) => unsafe { check(validator.0, new) },
        }
    }

    /// Calls each watch with its key, the reference `this` and the old and
    /// new values (all borrowed), as `(f key ref old new)`. The first
    /// exception a watch throws is the error; the change has been made.
    pub(crate) unsafe fn notify(&self, this: *mut Value, old: *mut Value, new: *mut Value) -> Result<(), *mut Value> {
        if !self.used.load(Ordering::Acquire) {
            return Ok(());
        }
        let watches = self.watches.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let nil = Value::nil();
        let or_nil = |v: *mut Value| if v.is_null() { nil } else { v };
        for (key, f) in &watches {
            let args = [key.0, this, or_nil(old), or_nil(new)];
            let result = unsafe { crate::function::clorus_function_call(f.0, args.as_ptr(), args.len() as i32) };
            if crate::error::is_exception(result) {
                unsafe { clorus_release(nil) };
                return Err(result);
            }
            unsafe { clorus_release(result) };
        }
        unsafe { clorus_release(nil) };
        Ok(())
    }

    /// Whether any watch is set, so a change worth no notification can
    /// skip reading its old value.
    pub(crate) fn has_watches(&self) -> bool {
        self.used.load(Ordering::Acquire) && !self.watches.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    unsafe fn add_watch(&self, key: *mut Value, f: *mut Value) {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        match watches.iter_mut().find(|(k, _)| unsafe { crate::value::clorus_equals(k.0, key) }) {
            Some(watch) => watch.1 = unsafe { Owned::new(f) },
            None => watches.push((unsafe { Owned::new(key) }, unsafe { Owned::new(f) })),
        }
        self.used.store(true, Ordering::Release);
    }

    unsafe fn remove_watch(&self, key: *mut Value) {
        self.watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(k, _)| !unsafe { crate::value::clorus_equals(k.0, key) });
    }

    unsafe fn set_validator(&self, f: *mut Value) {
        let f = (!f.is_null() && unsafe { crate::value::tag_of(f) } != ValueTag::Nil).then(|| unsafe { Owned::new(f) });
        *self.validator.lock().unwrap_or_else(|e| e.into_inner()) = f;
        self.used.store(true, Ordering::Release);
    }
}

/// `(validator new)`: Ok when true; its exception, or the invalid-state
/// error when false or nil.
unsafe fn check(validator: *mut Value, new: *mut Value) -> Result<(), *mut Value> {
    let nil = Value::nil();
    let args = [if new.is_null() { nil } else { new }];
    let result = unsafe { crate::function::clorus_function_call(validator, args.as_ptr(), 1) };
    unsafe { clorus_release(nil) };
    if crate::error::is_exception(result) {
        return Err(result);
    }
    let valid = unsafe { crate::value::clorus_is_truthy(result) } != 0;
    unsafe { clorus_release(result) };
    if valid {
        Ok(())
    } else {
        Err(invalid_state())
    }
}

/// The error a value a validator rejects raises, as Clojure's.
pub(crate) fn invalid_state() -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalState, "Invalid reference state")
}

/// The `Reference` of an atom, ref, agent or var value (borrowed).
pub(crate) unsafe fn reference_of<'a>(val: *mut Value) -> Option<&'a Reference> {
    if val.is_null() {
        return None;
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Atom => Some(unsafe { &(*((*val).as_ptr() as *const crate::atom::ClorusAtom)).reference }),
        ValueTag::Ref => Some(unsafe { &(*((*val).as_ptr() as *const crate::ref_type::ClorusRef)).reference }),
        ValueTag::Agent => Some(unsafe { &(*((*val).as_ptr() as *const crate::agent::ClorusAgent)).reference }),
        ValueTag::Var => Some(unsafe { &(*(*val).as_var()).reference }),
        _ => None,
    }
}

/// The current value of a reference (owned): what a validator set on it
/// first checks.
unsafe fn current_value(val: *mut Value) -> *mut Value {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Atom => unsafe { (*((*val).as_ptr() as *const crate::atom::ClorusAtom)).deref() },
        ValueTag::Ref => unsafe { (*((*val).as_ptr() as *const crate::ref_type::ClorusRef)).deref() },
        ValueTag::Agent => unsafe { (*((*val).as_ptr() as *const crate::agent::ClorusAgent)).deref() },
        _ => {
            let root = unsafe { (*(*val).as_var()).root_owned() };
            if root.is_null() {
                Value::nil()
            } else {
                root
            }
        }
    }
}

fn not_a_reference(val: *mut Value) -> *mut Value {
    crate::protocols::cast_error(val, "clojure.lang.IRef")
}

/// `(add-watch reference key f)`: returns the reference. Borrows all.
///
/// # Safety
///
/// `reference`, `key` and `f` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_add_watch(reference: *mut Value, key: *mut Value, f: *mut Value) -> *mut Value {
    unsafe {
        let Some(r) = reference_of(reference) else {
            return not_a_reference(reference);
        };
        r.add_watch(key, f);
        clorus_retain(reference);
        reference
    }
}

/// `(remove-watch reference key)`: returns the reference. Borrows all.
///
/// # Safety
///
/// `reference` and `key` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_remove_watch(reference: *mut Value, key: *mut Value) -> *mut Value {
    unsafe {
        let Some(r) = reference_of(reference) else {
            return not_a_reference(reference);
        };
        r.remove_watch(key);
        clorus_retain(reference);
        reference
    }
}

/// `(set-validator! reference f)`: f (nil for none) must accept the
/// current value, or it raises what `validate` does and is not set.
/// Returns nil. Borrows all.
///
/// # Safety
///
/// `reference` and `f` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_validator(reference: *mut Value, f: *mut Value) -> *mut Value {
    let Some(r) = (unsafe { reference_of(reference) }) else {
        return not_a_reference(reference);
    };
    if !f.is_null() && unsafe { crate::value::tag_of(f) } != ValueTag::Nil {
        let current = unsafe { current_value(reference) };
        let checked = unsafe { check(f, current) };
        unsafe { clorus_release(current) };
        if let Err(exception) = checked {
            return exception;
        }
    }
    unsafe { r.set_validator(f) };
    Value::nil()
}

/// `(get-validator reference)`: its validator, or nil. Borrows it.
///
/// # Safety
///
/// `reference` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_get_validator(reference: *mut Value) -> *mut Value {
    let Some(r) = (unsafe { reference_of(reference) }) else {
        return not_a_reference(reference);
    };
    match r.validator() {
        Some(f) => {
            unsafe { clorus_retain(f.0) };
            f.0
        }
        None => Value::nil(),
    }
}
