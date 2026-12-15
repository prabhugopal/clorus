//! Transient collections, as Clojure's: `(transient coll)` of a vector,
//! hash map or hash set, edited with `conj!`, `assoc!`, `dissoc!`, `disj!`
//! and `pop!`, then made persistent again with `persistent!`, after which
//! it may not be used.
//!
//! A transient holds the persistent collection it currently is and edits
//! by replacing it with the persistent result of each operation, so it
//! behaves as Clojure's does. Clojure's transients also edit their nodes
//! in place, which makes them faster than persistent updates; these are as
//! fast as those.

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What kind of collection a transient edits.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Vector,
    Map,
    Set,
}

pub(crate) struct Transient {
    kind: Kind,
    /// The collection the transient currently is, owned.
    coll: Mutex<*mut Value>,
    /// False once `persistent!` has been called.
    live: AtomicBool,
}

// The pointer is to an immutable, thread-safe value, guarded by the mutex.
unsafe impl Send for Transient {}
unsafe impl Sync for Transient {}

impl Drop for Transient {
    fn drop(&mut self) {
        let coll = *self.coll.get_mut().unwrap_or_else(|e| e.into_inner());
        if !coll.is_null() {
            clorus_release(coll);
        }
    }
}

impl Transient {
    /// Java's class of the transient, as Clojure names it.
    pub(crate) fn class_name(&self) -> &'static str {
        match self.kind {
            Kind::Vector => "clojure.lang.PersistentVector$TransientVector",
            Kind::Map => "clojure.lang.PersistentHashMap$TransientHashMap",
            Kind::Set => "clojure.lang.PersistentHashSet$TransientHashSet",
        }
    }
}

/// Free a Transient value's reference to its transient.
pub(crate) unsafe fn release_transient_value(val: *mut Value) {
    drop(Arc::from_raw((*val).as_ptr() as *const Transient));
}

/// The transient a Transient value is, borrowed.
pub(crate) unsafe fn transient_of<'a>(val: *mut Value) -> Option<&'a Transient> {
    (!val.is_null() && (*val).tag() == ValueTag::Transient).then(|| &*((*val).as_ptr() as *const Transient))
}

/// The collection a transient currently is, retained, for reading it
/// (`count`, `get`, `nth`, `contains?`, calling it); None for anything
/// but a transient. A transient made persistent reads as what it became.
pub(crate) unsafe fn contents(val: *mut Value) -> Option<*mut Value> {
    let t = transient_of(val)?;
    let coll = *t.coll.lock().unwrap_or_else(|e| e.into_inner());
    clorus_retain(coll);
    Some(coll)
}

fn used_after_persistent() -> *mut Value {
    crate::value::runtime_error("Transient used after persistent! call", Value::nil())
}

/// `(transient coll)`. Borrows `coll`.
#[no_mangle]
pub extern "C" fn clorus_transient(coll: *mut Value) -> *mut Value {
    unsafe {
        let sorted = crate::collections::sorted::sorted_map_of(coll).is_some();
        let kind = match if coll.is_null() { ValueTag::Nil } else { (*coll).tag() } {
            ValueTag::Vector => Some(Kind::Vector),
            ValueTag::HashMap if !sorted => Some(Kind::Map),
            ValueTag::HashSet if !sorted => Some(Kind::Set),
            _ => None,
        };
        let Some(kind) = kind else {
            return crate::protocols::cast_error(coll, "clojure.lang.IEditableCollection");
        };
        clorus_retain(coll);
        let t = Transient { kind, coll: Mutex::new(coll), live: AtomicBool::new(true) };
        Value::from_ptr(ValueTag::Transient, Arc::into_raw(Arc::new(t)) as *mut u8)
    }
}

/// `(persistent! t)`: the collection, owned; `t` may not be used again.
#[no_mangle]
pub extern "C" fn clorus_persistent(t: *mut Value) -> *mut Value {
    unsafe {
        let Some(transient) = transient_of(t) else {
            return crate::protocols::cast_error(t, "clojure.lang.ITransientCollection");
        };
        let coll = transient.coll.lock().unwrap_or_else(|e| e.into_inner());
        if !transient.live.swap(false, Ordering::AcqRel) {
            return used_after_persistent();
        }
        clorus_retain(*coll);
        *coll
    }
}

/// `t` edited by `edit`, a persistent operation on its collection that
/// returns the new collection, owned, or an exception; `t` is returned,
/// retained. Only transients of `kinds` take it: others raise a cast
/// error to `interface`.
unsafe fn edit(t: *mut Value, kinds: &[Kind], interface: &str, edit: impl FnOnce(*mut Value) -> *mut Value) -> *mut Value {
    let Some(transient) = transient_of(t).filter(|tr| kinds.contains(&tr.kind)) else {
        return crate::protocols::cast_error(t, interface);
    };
    let mut coll = transient.coll.lock().unwrap_or_else(|e| e.into_inner());
    if !transient.live.load(Ordering::Acquire) {
        return used_after_persistent();
    }
    let edited = edit(*coll);
    if crate::value::clorus_is_exception(edited) {
        return edited;
    }
    clorus_release(*coll);
    *coll = edited;
    clorus_retain(t);
    t
}

const ANY: &[Kind] = &[Kind::Vector, Kind::Map, Kind::Set];

/// `(conj! t x)`. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_transient_conj(t: *mut Value, x: *mut Value) -> *mut Value {
    unsafe { edit(t, ANY, "clojure.lang.ITransientCollection", |coll| crate::collections::clorus_conj(coll, x)) }
}

/// `(assoc! t k v)`. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_transient_assoc(t: *mut Value, k: *mut Value, v: *mut Value) -> *mut Value {
    unsafe {
        edit(t, &[Kind::Vector, Kind::Map], "clojure.lang.ITransientAssociative", |coll| {
            crate::collections::clorus_assoc(coll, k, v)
        })
    }
}

/// `(dissoc! t k)`. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_transient_dissoc(t: *mut Value, k: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Map], "clojure.lang.ITransientMap", |coll| crate::collections::map_ops::clorus_map_dissoc(coll, k)) }
}

/// `(disj! t x)`. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_transient_disj(t: *mut Value, x: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Set], "clojure.lang.ITransientSet", |coll| crate::set::clorus_set_disj(coll, x)) }
}

/// `(pop! t)`. Borrows `t`.
#[no_mangle]
pub extern "C" fn clorus_transient_pop(t: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Vector], "clojure.lang.ITransientVector", |coll| crate::vector::clorus_vector_pop(coll)) }
}
