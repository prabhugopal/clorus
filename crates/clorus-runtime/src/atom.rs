//! Atom implementation for Clorus
//! Provides thread-safe mutable references with atomic updates

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::sync::{Mutex, MutexGuard};

/// Atom - A mutable reference that can be updated atomically
/// Similar to Clojure's atom, provides thread-safe mutation.
///
/// The current value is guarded by a short lock that covers only reading
/// the pointer together with retaining it, and replacing it. Reading and
/// retaining must be one step: otherwise another thread can replace and
/// free the value in between. Update functions run outside the lock, with
/// compare-and-set retries as in Clojure.
pub struct ClorusAtom {
    current: Mutex<Slot>,
    /// Its validator and watches.
    pub(crate) reference: crate::reference::Reference,
}

/// The atom's owned reference to its current value.
struct Slot(*mut Value);

// The slot is only touched under the mutex, and `Value` reference counts are
// atomic, so the pointer may move between threads.
unsafe impl Send for Slot {}

use crate::error::is_exception;

impl ClorusAtom {
    /// Create a new atom with the given initial value
    pub(crate) unsafe fn new(initial: *mut Value) -> *mut Self {
        if !initial.is_null() {
            unsafe { clorus_retain(initial) };
        }
        Box::into_raw(Box::new(ClorusAtom {
            current: Mutex::new(Slot(initial)),
            reference: Default::default(),
        }))
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The current value, owned by the caller (deref).
    pub(crate) unsafe fn deref(&self) -> *mut Value {
        let slot = self.slot();
        if !slot.0.is_null() {
            unsafe { clorus_retain(slot.0) };
        }
        slot.0
    }

    /// Set the value to `new_val`, borrowed, once the validator accepts
    /// it (reset!). Returns the old value, owned.
    pub(crate) unsafe fn reset(&self, new_val: *mut Value) -> Result<*mut Value, *mut Value> {
        (unsafe { self.reference.validate(new_val) })?;
        if !new_val.is_null() {
            unsafe { clorus_retain(new_val) };
        }
        Ok(std::mem::replace(&mut self.slot().0, new_val))
    }

    /// `(swap-vals! atom f & args)`: the value becomes `(f old args...)`,
    /// retried until no other thread changed it meanwhile. Returns the old
    /// and new values, owned; if `f` throws, the atom is unchanged and the
    /// exception is the error. Borrows `func_val` and `args`.
    pub(crate) unsafe fn swap(&self, func_val: *mut Value, args: &[*mut Value]) -> Result<(*mut Value, *mut Value), *mut Value> {
        let mut call_args = Vec::with_capacity(args.len() + 1);
        loop {
            let current = unsafe { self.deref() };
            call_args.clear();
            call_args.push(current);
            call_args.extend_from_slice(args);
            let new_val = unsafe { crate::function::clorus_function_call(func_val, call_args.as_ptr(), call_args.len() as i32) };
            if is_exception(new_val) {
                if !current.is_null() {
                    unsafe { clorus_release(current) };
                }
                return Err(new_val);
            }
            if let Err(invalid) = unsafe { self.reference.validate(new_val) } {
                crate::value::release_all([current, new_val].into_iter().filter(|v| !v.is_null()));
                return Err(invalid);
            }
            if unsafe { self.compare_and_set(current, new_val) } {
                return Ok((current, new_val));
            }
            // Another thread updated the atom first: discard and retry.
            if !current.is_null() {
                unsafe { clorus_release(current) };
            }
            if !new_val.is_null() {
                unsafe { clorus_release(new_val) };
            }
        }
    }

    /// Set the value to `new` if it is still `old`. As in Clojure the test
    /// is identity, except for immutable scalars, which Clorus boxes afresh
    /// each time: two equal longs, keywords or characters are one value
    /// (Clojure interns keywords and caches small longs).
    pub(crate) unsafe fn compare_and_set(&self, old: *mut Value, new: *mut Value) -> bool {
        let replaced = {
            let mut slot = self.slot();
            if !unsafe { crate::value::identical(slot.0, old) } {
                None
            } else {
                if !new.is_null() {
                    unsafe { clorus_retain(new) };
                }
                Some(std::mem::replace(&mut slot.0, new))
            }
        };
        match replaced {
            Some(previous) => {
                if !previous.is_null() {
                    unsafe { clorus_release(previous) };
                }
                true
            }
            None => false,
        }
    }
}

/// Release an atom and its contents
pub(crate) unsafe fn release_atom(atom: *mut ClorusAtom) {
    if atom.is_null() {
        return;
    }
    let atom = unsafe { Box::from_raw(atom) };
    let current = atom.slot().0;
    if !current.is_null() {
        unsafe { clorus_release(current) };
    }
}

// ========================================
// FFI exports for LLVM
// ========================================

/// Create a new atom
///
/// # Safety
///
/// `initial` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_atom(initial: *mut Value) -> *mut Value {
    unsafe {
        let atom_ptr = ClorusAtom::new(initial);
        Value::from_ptr(ValueTag::Atom, atom_ptr as *mut u8)
    }
}

/// Dereference an atom - read its current value
///
/// # Safety
///
/// `atom_val` is a live value (`atom_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_deref(atom_val: *mut Value) -> *mut Value {
    if atom_val.is_null() {
        return Value::nil();
    }

    {
        let tag = unsafe { crate::value::header_of(atom_val) }.tag();

        // Handle atoms
        if tag == ValueTag::Atom {
            let atom_ptr = unsafe { (*atom_val).as_ptr() } as *mut ClorusAtom;
            return unsafe { (*atom_ptr).deref() };
        }

        // Handle refs
        if tag == ValueTag::Ref {
            return unsafe { crate::ref_type::clorus_ref_deref(atom_val) };
        }

        // Handle agents
        if tag == ValueTag::Agent {
            return unsafe { crate::agent::clorus_agent_deref(atom_val) };
        }

        // A var derefs to its current value (its binding, else its root).
        if tag == ValueTag::Var {
            return unsafe { crate::var::clorus_deref_var_value(atom_val) };
        }

        if let Some(d) = unsafe { crate::deferred::deferred_of(atom_val) } {
            return match unsafe { crate::deferred::deref(d, None) } {
                Ok(Some(v)) => v,
                Ok(None) => Value::nil(),
                Err(error) => error,
            };
        }

        // A deftype or reify implementing IDeref.
        if let Some(v) = unsafe { crate::protocols::invoke_host("clojure.lang.IDeref/deref", atom_val) } {
            return v;
        }

        crate::protocols::cast_error(atom_val, "clojure.lang.IDeref")
    }
}

/// The atom `val` is, borrowed, or the cast error `swap!` and the rest
/// raise for anything else.
unsafe fn atom_of<'a>(val: *mut Value) -> Result<&'a ClorusAtom, *mut Value> {
    if val.is_null() || unsafe { crate::value::header_of(val) }.tag() != ValueTag::Atom {
        return Err(crate::protocols::cast_error(val, "clojure.lang.IAtom"));
    }
    Ok(unsafe { &*((*val).as_ptr() as *mut ClorusAtom) })
}

/// The vector `[old new]`, of owned values it takes.
unsafe fn old_and_new(old: *mut Value, new: *mut Value) -> *mut Value {
    let old = if old.is_null() { Value::nil() } else { old };
    let new = if new.is_null() { Value::nil() } else { new };
    let empty = crate::vector::clorus_vector_empty();
    let with_old = unsafe { crate::vector::clorus_vector_conj(empty, old) };
    unsafe { crate::value::clorus_release(empty) };
    let result = unsafe { crate::vector::clorus_vector_conj(with_old, new) };
    unsafe { crate::value::clorus_release(with_old) };
    unsafe { crate::value::clorus_release(old) };
    unsafe { crate::value::clorus_release(new) };
    result
}

/// Tells the watches of `atom_val` of its change from `old` to `new`
/// (all borrowed): the exception a watch throws, or None.
unsafe fn changed(atom_val: *mut Value, atom: &ClorusAtom, old: *mut Value, new: *mut Value) -> Option<*mut Value> {
    (unsafe { atom.reference.notify(atom_val, old, new) }).err()
}

/// `atom` reset to `new_val`: the old value, owned, or the exception
/// raised (the validator's, or a watch's once it has changed).
unsafe fn reset_with(atom_val: *mut Value, new_val: *mut Value) -> Result<*mut Value, *mut Value> {
    let atom = unsafe { atom_of(atom_val) }?;
    let old = unsafe { atom.reset(new_val) }?;
    if let Some(exception) = unsafe { changed(atom_val, atom, old, new_val) } {
        if !old.is_null() {
            unsafe { clorus_release(old) };
        }
        return Err(exception);
    }
    Ok(old)
}

/// `(reset! atom new)`: borrows `new_val`; returns it, owned.
///
/// # Safety
///
/// `atom_val` and `new_val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_reset(atom_val: *mut Value, new_val: *mut Value) -> *mut Value {
    match unsafe { reset_with(atom_val, new_val) } {
        Ok(old) => {
            if !old.is_null() {
                unsafe { clorus_release(old) };
            }
            if !new_val.is_null() {
                unsafe { clorus_retain(new_val) };
            }
            new_val
        }
        Err(e) => e,
    }
}

/// `(reset-vals! atom new)`: `[old new]`. Borrows its arguments.
///
/// # Safety
///
/// `atom_val` and `new_val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_reset_vals(atom_val: *mut Value, new_val: *mut Value) -> *mut Value {
    match unsafe { reset_with(atom_val, new_val) } {
        Ok(old) => {
            if !new_val.is_null() {
                unsafe { clorus_retain(new_val) };
            }
            unsafe { old_and_new(old, new_val) }
        }
        Err(e) => e,
    }
}

/// `atom` swapped with `(apply f old args)`, `args` a seqable (nil for
/// none): the old and new values, owned, or the exception raised.
unsafe fn swap_with(atom_val: *mut Value, f: *mut Value, args: *mut Value) -> Result<(*mut Value, *mut Value), *mut Value> {
    let atom = unsafe { atom_of(atom_val) }?;
    let extra = crate::function::realize_items(args)?;
    let result = unsafe { atom.swap(f, &extra) };
    crate::value::release_all(extra);
    let (old, new) = result?;
    if let Some(exception) = unsafe { changed(atom_val, atom, old, new) } {
        crate::value::release_all([old, new].into_iter().filter(|v| !v.is_null()));
        return Err(exception);
    }
    Ok((old, new))
}

/// `(swap! atom f & args)`: the new value, owned. Borrows its arguments.
///
/// # Safety
///
/// `atom_val`, `f` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_swap(atom_val: *mut Value, f: *mut Value, args: *mut Value) -> *mut Value {
    match unsafe { swap_with(atom_val, f, args) } {
        Ok((old, new)) => {
            if !old.is_null() {
                unsafe { clorus_release(old) };
            }
            new
        }
        Err(e) => e,
    }
}

/// `(swap-vals! atom f & args)`: `[old new]`. Borrows its arguments.
///
/// # Safety
///
/// `atom_val`, `f` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_swap_vals(atom_val: *mut Value, f: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        match swap_with(atom_val, f, args) {
            Ok((old, new)) => old_and_new(old, new),
            Err(e) => e,
        }
    }
}

/// `(compare-and-set! atom old new)`.
///
/// # Safety
///
/// `atom_val`, `old_val` and `new_val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_compare_and_set(atom_val: *mut Value, old_val: *mut Value, new_val: *mut Value) -> *mut Value {
    let atom = match unsafe { atom_of(atom_val) } {
        Ok(atom) => atom,
        Err(e) => return e,
    };
    // The validator checks the new value first, as Clojure's does.
    if let Err(invalid) = unsafe { atom.reference.validate(new_val) } {
        return invalid;
    }
    if !unsafe { atom.compare_and_set(old_val, new_val) } {
        return Value::boolean(false);
    }
    match unsafe { changed(atom_val, atom, old_val, new_val) } {
        Some(exception) => exception,
        None => Value::boolean(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_atom_create_and_deref() {
        let val = Value::double(42.0);
        let atom = unsafe { clorus_atom(val) };

        unsafe {
            assert_eq!(crate::value::header_of(atom).tag(), ValueTag::Atom);

            let derefed = clorus_deref(atom);
            assert_eq!((*derefed).as_double(), 42.0);

            crate::value::clorus_release(atom);
            crate::value::clorus_release(val);
            crate::value::clorus_release(derefed);
        }
    }

    #[test]
    fn test_atom_reset() {
        let val1 = Value::double(10.0);
        let val2 = Value::double(20.0);
        let atom = unsafe { clorus_atom(val1) };

        let result = unsafe { clorus_reset(atom, val2) };
        {
            unsafe { assert_eq!((*result).as_double(), 20.0); }

            let derefed = unsafe { clorus_deref(atom) };
            unsafe { assert_eq!((*derefed).as_double(), 20.0); }

            // `result` is a reference of its own: val2 is still ours.
            unsafe { crate::value::clorus_release(atom) };
            unsafe { crate::value::clorus_release(val1) };
            unsafe { crate::value::clorus_release(val2) };
            unsafe { crate::value::clorus_release(result) };
            unsafe { crate::value::clorus_release(derefed) };
        }
    }

    extern "C" fn increment(value: *mut Value, _env: *mut i8) -> *mut Value {
        Value::long(unsafe { crate::value::long_of(value) } + 1)
    }

    extern "C" fn fail(_value: *mut Value, _env: *mut i8) -> *mut Value {
        crate::error::raise(crate::error::Kind::IllegalState, "update failed")
    }

    /// Readers and writers on different threads: every update lands, and no
    /// reader ever sees a freed value (run under AddressSanitizer or with
    /// the debug-rc feature to check the latter).
    #[test]
    fn test_atom_concurrent_swap_and_deref() {
        const THREADS: usize = 8;
        const UPDATES: i64 = 2_000;
        let initial = Value::long(0);
        let atom = unsafe { clorus_atom(initial) };
        unsafe { crate::value::clorus_release(initial) };
        let inc = unsafe { crate::function::clorus_function_new(increment as *const u8, 1, std::ptr::null(), 0) };

        struct Shared(*mut Value, *mut Value);
        unsafe impl Send for Shared {}
        unsafe impl Sync for Shared {}
        let shared = std::sync::Arc::new(Shared(atom, inc));

        let threads: Vec<_> = (0..THREADS)
            .map(|i| {
                let shared = shared.clone();
                std::thread::spawn(move || {
                    let Shared(atom, inc) = *shared;
                    for _ in 0..UPDATES {
                        if i % 2 == 0 {
                            let new = unsafe { clorus_swap(atom, inc, std::ptr::null_mut()) };
                            unsafe { crate::value::clorus_release(new) };
                        } else {
                            let seen = unsafe { clorus_deref(atom) };
                            assert_eq!(unsafe { crate::value::header_of(seen).tag() }, ValueTag::Long);
                            unsafe { crate::value::clorus_release(seen) };
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let last = unsafe { clorus_deref(atom) };
        assert_eq!(unsafe { crate::value::long_of(last) }, (THREADS as i64 / 2) * UPDATES);
        unsafe { crate::value::clorus_release(last) };
        unsafe { crate::value::clorus_release(inc) };
        unsafe { crate::value::clorus_release(atom) };
    }

    #[test]
    fn test_swap_that_raises_leaves_atom_unchanged() {
        let initial = Value::long(7);
        let atom = unsafe { clorus_atom(initial) };
        unsafe { crate::value::clorus_release(initial) };
        let failing = unsafe { crate::function::clorus_function_new(fail as *const u8, 1, std::ptr::null(), 0) };

        let result = unsafe { clorus_swap(atom, failing, std::ptr::null_mut()) };
        assert!(is_exception(result));
        let current = unsafe { clorus_deref(atom) };
        assert_eq!(unsafe { crate::value::long_of(current) }, 7);

        for value in [result, current, failing, atom] {
            unsafe { crate::value::clorus_release(value) };
        }
    }
}
