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
    /// The interfaces this transient implements, as Clojure's: every
    /// transient is counted and callable; a vector's has items by index, a
    /// map's values by key.
    pub(crate) fn interfaces(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Vector => &["Counted", "Indexed", "IFn"],
            Kind::Map => &["Counted", "ILookup", "IFn"],
            Kind::Set => &["Counted", "IFn"],
        }
    }

    /// Is this an associative transient (`ITransientAssociative2`): a
    /// vector's or a map's, not a set's?
    pub(crate) fn associative(&self) -> bool {
        self.kind != Kind::Set
    }

    pub(crate) fn class_name(&self) -> &'static str {
        match self.kind {
            Kind::Vector => "clojure.lang.PersistentVector$TransientVector",
            Kind::Map => {
                // An array map's transient is its own class, as Clojure's.
                let coll = *self.coll.lock().unwrap_or_else(|e| e.into_inner());
                if unsafe { (*((*coll).as_ptr() as *const crate::map::ClorusHashMap)).is_array_map() } {
                    "clojure.lang.PersistentArrayMap$TransientArrayMap"
                } else {
                    "clojure.lang.PersistentHashMap$TransientHashMap"
                }
            }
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

/// The collection the transient `val` currently is, retained, for reading
/// it (`count`, `get`, `nth`, `contains?`, calling it); as Clojure's, a
/// transient made persistent may not be read.
pub(crate) unsafe fn contents(val: *mut Value) -> crate::interfaces::Raises<*mut Value> {
    let t = transient_of(val).expect("a transient");
    let coll = *t.coll.lock().unwrap_or_else(|e| e.into_inner());
    if !t.live.load(Ordering::Acquire) {
        return Err(used_after_persistent());
    }
    clorus_retain(coll);
    Ok(coll)
}

fn used_after_persistent() -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalAccess, "Transient used after persistent! call")
}

/// `(transient coll)`. Borrows `coll`.
#[no_mangle]
pub extern "C" fn clorus_transient(coll: *mut Value) -> *mut Value {
    unsafe {
        let sorted = crate::collections::sorted::sorted_map_of(coll).is_some();
        let kind = match if coll.is_null() { ValueTag::Nil } else { (*coll).tag() } {
            // A vector vector-of made has no transient, as Clojure's.
            ValueTag::Vector if crate::vector::is_typed(coll) => None,
            ValueTag::Vector => Some(Kind::Vector),
            ValueTag::HashMap if !sorted => Some(Kind::Map),
            ValueTag::HashSet if !sorted => Some(Kind::Set),
            _ => None,
        };
        let Some(kind) = kind else {
            if crate::vector::is_typed(coll) {
                return crate::error::raise(crate::error::Kind::Cast, "a vector made by vector-of has no transient");
            }
            return crate::protocols::cast_error(coll, "clojure.lang.IEditableCollection");
        };
        // Without its metadata: a transient has none, and neither has the
        // collection persistent! makes of it, as Clojure's.
        let coll = if (*coll).header().has_metadata() {
            crate::value::clorus_value_with_meta(coll, Value::nil())
        } else {
            clorus_retain(coll);
            coll
        };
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

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{ContainsKey, Counted, ILookup, Indexed, Raises, ValueType};

/// A transient vector, map or set: read as the collection it currently is,
/// as Clojure's are (count, lookup, `contains?` and, for a vector, `nth`);
/// not seqable.
pub(crate) struct TransientType;
pub(crate) static TRANSIENT: TransientType = TransientType;

/// `read` applied to the collection the transient `this` currently is.
unsafe fn reading<T>(this: *mut Value, read: impl FnOnce(*mut Value) -> Raises<T>) -> Raises<T> {
    let coll = contents(this)?;
    let result = read(coll);
    clorus_release(coll);
    result
}

impl ValueType for TransientType {
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
    fn contains(&self) -> Option<&dyn ContainsKey> {
        Some(self)
    }
}

impl Counted for TransientType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        reading(this, |coll| crate::interfaces::count(coll))
    }
}

impl Indexed for TransientType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        if transient_of(this).expect("a transient").kind != Kind::Vector {
            return Err(crate::interfaces::nth_not_supported(this));
        }
        reading(this, |coll| crate::interfaces::nth(coll, index))
    }
}

impl ILookup for TransientType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        reading(this, |coll| crate::interfaces::get(coll, key))
    }
}

impl ContainsKey for TransientType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        reading(this, |coll| crate::interfaces::contains(coll, key))
    }
}
