/// Atom implementation for Clorus
/// Provides thread-safe mutable references with atomic updates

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
}

/// The atom's owned reference to its current value.
struct Slot(*mut Value);

// The slot is only touched under the mutex, and `Value` reference counts are
// atomic, so the pointer may move between threads.
unsafe impl Send for Slot {}

fn is_exception(value: *mut Value) -> bool {
    !value.is_null() && unsafe { (*value).header().tag() } == ValueTag::Exception
}

impl ClorusAtom {
    /// Create a new atom with the given initial value
    pub unsafe fn new(initial: *mut Value) -> *mut Self {
        if !initial.is_null() {
            clorus_retain(initial);
        }
        Box::into_raw(Box::new(ClorusAtom {
            current: Mutex::new(Slot(initial)),
        }))
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The current value, owned by the caller (deref).
    pub unsafe fn deref(&self) -> *mut Value {
        let slot = self.slot();
        if !slot.0.is_null() {
            clorus_retain(slot.0);
        }
        slot.0
    }

    /// Set the atom to a new value (reset!). Returns `new_val`.
    /// Set the value to `new_val`, borrowed. Returns it, owned.
    pub unsafe fn reset(&self, new_val: *mut Value) -> *mut Value {
        if !new_val.is_null() {
            clorus_retain(new_val);
            clorus_retain(new_val);
        }
        let old = std::mem::replace(&mut self.slot().0, new_val);
        if !old.is_null() {
            clorus_release(old);
        }
        new_val
    }

    /// Update the atom by applying a function value (swap!). Returns the
    /// new value, owned by the caller. If the function raises, the atom is
    /// unchanged and the exception is returned.
    pub unsafe fn swap(&self, func_val: *mut Value, arg: *mut Value) -> *mut Value {
        loop {
            let current = self.deref();
            let new_val = if arg.is_null() {
                let call_args = [current];
                crate::function::clorus_function_call(func_val, call_args.as_ptr(), 1)
            } else {
                let call_args = [current, arg];
                crate::function::clorus_function_call(func_val, call_args.as_ptr(), 2)
            };
            if is_exception(new_val) {
                if !current.is_null() {
                    clorus_release(current);
                }
                return new_val;
            }
            let swapped = self.compare_and_set(current, new_val);
            if !current.is_null() {
                clorus_release(current);
            }
            if swapped {
                return new_val;
            }
            // Another thread updated the atom first: discard and retry.
            if !new_val.is_null() {
                clorus_release(new_val);
            }
        }
    }

    /// Set the value to `new` if it is still `old`. As in Clojure the test
    /// is identity, except for immutable scalars, which Clorus boxes afresh
    /// each time: two equal longs, keywords or characters are one value
    /// (Clojure interns keywords and caches small longs).
    pub unsafe fn compare_and_set(&self, old: *mut Value, new: *mut Value) -> bool {
        let replaced = {
            let mut slot = self.slot();
            if !crate::value::identical(slot.0, old) {
                None
            } else {
                if !new.is_null() {
                    clorus_retain(new);
                }
                Some(std::mem::replace(&mut slot.0, new))
            }
        };
        match replaced {
            Some(previous) => {
                if !previous.is_null() {
                    clorus_release(previous);
                }
                true
            }
            None => false,
        }
    }
}

/// Release an atom and its contents
pub unsafe fn release_atom(atom: *mut ClorusAtom) {
    if atom.is_null() {
        return;
    }
    let atom = Box::from_raw(atom);
    let current = atom.slot().0;
    if !current.is_null() {
        clorus_release(current);
    }
}

// ========================================
// FFI exports for LLVM
// ========================================

/// Create a new atom
#[no_mangle]
pub extern "C" fn clorus_atom(initial: *mut Value) -> *mut Value {
    unsafe {
        let atom_ptr = ClorusAtom::new(initial);
        Value::from_ptr(ValueTag::Atom, atom_ptr as *mut u8)
    }
}

/// Dereference an atom - read its current value
#[no_mangle]
pub extern "C" fn clorus_deref(atom_val: *mut Value) -> *mut Value {
    if atom_val.is_null() {
        return Value::nil();
    }

    unsafe {
        let tag = (*atom_val).header().tag();

        // Handle atoms
        if tag == ValueTag::Atom {
            let atom_ptr = (*atom_val).as_ptr() as *mut ClorusAtom;
            return (*atom_ptr).deref();
        }

        // Handle refs
        if tag == ValueTag::Ref {
            return crate::ref_type::clorus_ref_deref(atom_val);
        }

        // Handle agents
        if tag == ValueTag::Agent {
            return crate::agent::clorus_agent_deref(atom_val);
        }

        // A var derefs to its current value (its binding, else its root).
        if tag == ValueTag::Var {
            return crate::var::clorus_deref_var_value(atom_val);
        }

        if let Some(d) = crate::deferred::deferred_of(atom_val) {
            return match crate::deferred::deref(d, None) {
                Ok(Some(v)) => v,
                Ok(None) => Value::nil(),
                Err(error) => error,
            };
        }

        // A deftype or reify implementing IDeref.
        if let Some(v) = crate::protocols::invoke_host("clojure.lang.IDeref/deref", atom_val) {
            return v;
        }

        crate::value::runtime_error(
            &format!(
                "class {} cannot be cast to class clojure.lang.IDeref",
                crate::protocols::type_chain(atom_val)[0]
            ),
            Value::nil(),
        )
    }
}

/// Reset an atom to a new value (`reset!`). Borrows `new_val`, as every
/// primitive borrows its arguments, and returns it owned.
#[no_mangle]
pub extern "C" fn clorus_reset(atom_val: *mut Value, new_val: *mut Value) -> *mut Value {
    if atom_val.is_null() {
        return Value::nil();
    }

    unsafe {
        if (*atom_val).header().tag() != ValueTag::Atom {
            return Value::nil();
        }

        let atom_ptr = (*atom_val).as_ptr() as *mut ClorusAtom;
        (*atom_ptr).reset(new_val)
    }
}

/// Swap an atom - update by applying a function
/// For now, simplified version without retry loop
#[no_mangle]
pub extern "C" fn clorus_swap(
    atom_val: *mut Value,
    func_val: *mut Value,
    arg: *mut Value
) -> *mut Value {
    if atom_val.is_null() || func_val.is_null() {
        return Value::nil();
    }

    unsafe {
        if (*atom_val).header().tag() != ValueTag::Atom {
            return Value::nil();
        }

        let atom_ptr = (*atom_val).as_ptr() as *mut ClorusAtom;
        (*atom_ptr).swap(func_val, arg)
    }
}

/// Compare and set
#[no_mangle]
pub extern "C" fn clorus_compare_and_set(
    atom_val: *mut Value,
    old_val: *mut Value,
    new_val: *mut Value
) -> *mut Value {
    if atom_val.is_null() {
        return Value::boolean(false);
    }

    unsafe {
        if (*atom_val).header().tag() != ValueTag::Atom {
            return Value::boolean(false);
        }

        let atom_ptr = (*atom_val).as_ptr() as *mut ClorusAtom;
        let success = (*atom_ptr).compare_and_set(old_val, new_val);
        Value::boolean(success)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_atom_create_and_deref() {
        let val = Value::double(42.0);
        let atom = clorus_atom(val);

        unsafe {
            assert_eq!((*atom).header().tag(), ValueTag::Atom);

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
        let atom = clorus_atom(val1);

        let result = clorus_reset(atom, val2);
        unsafe {
            assert_eq!((*result).as_double(), 20.0);

            let derefed = clorus_deref(atom);
            assert_eq!((*derefed).as_double(), 20.0);

            // `result` is a reference of its own: val2 is still ours.
            crate::value::clorus_release(atom);
            crate::value::clorus_release(val1);
            crate::value::clorus_release(val2);
            crate::value::clorus_release(result);
            crate::value::clorus_release(derefed);
        }
    }

    extern "C" fn increment(value: *mut Value, _env: *mut i8) -> *mut Value {
        Value::long(unsafe { (*value).as_long() } + 1)
    }

    extern "C" fn fail(_value: *mut Value, _env: *mut i8) -> *mut Value {
        crate::value::runtime_error("update failed", Value::nil())
    }

    /// Readers and writers on different threads: every update lands, and no
    /// reader ever sees a freed value (run under AddressSanitizer or with
    /// the debug-rc feature to check the latter).
    #[test]
    fn test_atom_concurrent_swap_and_deref() {
        const THREADS: usize = 8;
        const UPDATES: i64 = 2_000;
        let initial = Value::long(0);
        let atom = clorus_atom(initial);
        crate::value::clorus_release(initial);
        let inc = crate::function::clorus_function_new(increment as *const u8, 1, std::ptr::null(), 0);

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
                            let new = clorus_swap(atom, inc, std::ptr::null_mut());
                            crate::value::clorus_release(new);
                        } else {
                            let seen = clorus_deref(atom);
                            assert_eq!(unsafe { (*seen).header().tag() }, ValueTag::Long);
                            crate::value::clorus_release(seen);
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let last = clorus_deref(atom);
        assert_eq!(unsafe { (*last).as_long() }, (THREADS as i64 / 2) * UPDATES);
        crate::value::clorus_release(last);
        crate::value::clorus_release(inc);
        crate::value::clorus_release(atom);
    }

    #[test]
    fn test_swap_that_raises_leaves_atom_unchanged() {
        let initial = Value::long(7);
        let atom = clorus_atom(initial);
        crate::value::clorus_release(initial);
        let failing = crate::function::clorus_function_new(fail as *const u8, 1, std::ptr::null(), 0);

        let result = clorus_swap(atom, failing, std::ptr::null_mut());
        assert!(is_exception(result));
        let current = clorus_deref(atom);
        assert_eq!(unsafe { (*current).as_long() }, 7);

        for value in [result, current, failing, atom] {
            crate::value::clorus_release(value);
        }
    }
}
