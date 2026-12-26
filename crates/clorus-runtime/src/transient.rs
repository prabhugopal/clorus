//! Transient collections, as Clojure's: `(transient coll)` of a vector,
//! hash map or hash set, edited with `conj!`, `assoc!`, `dissoc!`, `disj!`
//! and `pop!`, then made persistent again with `persistent!`, after which
//! it may not be used.
//!
//! A transient holds the persistent collection it currently is and edits
//! by replacing it with the persistent result of each operation, so it
//! behaves as Clojure's does. Once that collection is the transient's own
//! (after its first edit, unless something reads it at that moment),
//! `conj!` on a vector or set and `assoc!` on a map change it in place, as
//! Clojure's transients do: only nodes no persistent collection shares are
//! written; shared ones are copied first.

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::sync::atomic::{AtomicBool, Ordering};
use crate::lock::SpinLock;
use std::sync::Arc;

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
    coll: SpinLock<*mut Value>,
    /// False once `persistent!` has been called.
    live: AtomicBool,
}

// The pointer is to an immutable, thread-safe value, guarded by the mutex.
unsafe impl Send for Transient {}
unsafe impl Sync for Transient {}

impl Drop for Transient {
    fn drop(&mut self) {
        let coll = *self.coll.get_mut();
        if !coll.is_null() {
            unsafe { clorus_release(coll) };
        }
    }
}

impl Transient {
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
                let coll = *self.coll.lock();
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
    drop(unsafe { Arc::from_raw((*val).as_ptr() as *const Transient) });
}

/// The transient a Transient value is, borrowed.
pub(crate) unsafe fn transient_of<'a>(val: *mut Value) -> Option<&'a Transient> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Transient).then(|| unsafe { &*((*val).as_ptr() as *const Transient) })
}

/// The collection the transient `val` currently is, retained, for reading
/// it (`count`, `get`, `nth`, `contains?`, calling it); as Clojure's, a
/// transient made persistent may not be read.
pub(crate) unsafe fn contents(val: *mut Value) -> crate::interfaces::Raises<*mut Value> {
    let t = unsafe { transient_of(val) }.expect("a transient");
    let coll = *t.coll.lock();
    if !t.live.load(Ordering::Acquire) {
        return Err(used_after_persistent());
    }
    unsafe { clorus_retain(coll) };
    Ok(coll)
}

fn used_after_persistent() -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalAccess, "Transient used after persistent! call")
}

/// `(transient coll)`. Borrows `coll`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient(coll: *mut Value) -> *mut Value {
    let sorted = unsafe { crate::collections::sorted::sorted_map_of(coll) }.is_some();
    let kind = match if coll.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(coll) } } {
        // A vector vector-of made has no transient, as Clojure's.
        ValueTag::Vector if unsafe { crate::vector::is_typed(coll) } => None,
        ValueTag::Vector => Some(Kind::Vector),
        ValueTag::HashMap if !sorted => Some(Kind::Map),
        ValueTag::HashSet if !sorted => Some(Kind::Set),
        _ => None,
    };
    let Some(kind) = kind else {
        if unsafe { crate::vector::is_typed(coll) } {
            return crate::error::raise(crate::error::Kind::Cast, "a vector made by vector-of has no transient");
        }
        return crate::protocols::cast_error(coll, "clojure.lang.IEditableCollection");
    };
    // Without its metadata: a transient has none, and neither has the
    // collection persistent! makes of it, as Clojure's.
    let coll = if unsafe { crate::value::header_of(coll) }.has_metadata() {
        unsafe { crate::value::clorus_value_with_meta(coll, Value::nil()) }
    } else {
        unsafe { clorus_retain(coll) };
        coll
    };
    let t = Transient { kind, coll: SpinLock::new(coll), live: AtomicBool::new(true) };
    Value::from_ptr(ValueTag::Transient, Arc::into_raw(Arc::new(t)) as *mut u8)
}

/// `(persistent! t)`: the collection, owned; `t` may not be used again.
///
/// # Safety
///
/// `t` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_persistent(t: *mut Value) -> *mut Value {
    let Some(transient) = (unsafe { transient_of(t) }) else {
        return crate::protocols::cast_error(t, "clojure.lang.ITransientCollection");
    };
    let coll = transient.coll.lock();
    if !transient.live.swap(false, Ordering::AcqRel) {
        return used_after_persistent();
    }
    unsafe { clorus_retain(*coll) };
    *coll
}

/// What an edit made of a transient's collection.
enum Edited {
    /// It changed the collection in place.
    InPlace,
    /// A new collection, owned, or an exception.
    New(*mut Value),
}

/// `t` edited by `edit`, an operation on its collection (borrowed); `t`
/// is returned, retained. Only transients of `kinds` take it: others raise
/// a cast error to `interface`.
unsafe fn edit(t: *mut Value, kinds: &[Kind], interface: &str, edit: impl FnOnce(*mut Value) -> Edited) -> *mut Value {
    let Some(transient) = unsafe { transient_of(t) }.filter(|tr| kinds.contains(&tr.kind)) else {
        return crate::protocols::cast_error(t, interface);
    };
    let mut coll = transient.coll.lock();
    if !transient.live.load(Ordering::Acquire) {
        return used_after_persistent();
    }
    if let Edited::New(edited) = edit(*coll) {
        if unsafe { crate::value::clorus_is_exception(edited) } {
            return edited;
        }
        unsafe { clorus_release(*coll) };
        *coll = edited;
    }
    unsafe { clorus_retain(t) };
    t
}

const ANY: &[Kind] = &[Kind::Vector, Kind::Map, Kind::Set];

/// `(conj! t x)`. Borrows its arguments.
///
/// # Safety
///
/// `t` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient_conj(t: *mut Value, x: *mut Value) -> *mut Value {
    unsafe {
        edit(t, ANY, "clojure.lang.ITransientCollection", |coll| {
            // After its first edit a transient's collection is its own:
            // changed in place, as Clojure's transients are.
            if crate::collections::in_place::conj(coll, x) {
                return Edited::InPlace;
            }
            Edited::New(crate::collections::clorus_conj(coll, x))
        })
    }
}

/// `(assoc! t k v)`. Borrows its arguments.
///
/// # Safety
///
/// `t`, `k` and `v` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient_assoc(t: *mut Value, k: *mut Value, v: *mut Value) -> *mut Value {
    unsafe {
        edit(t, &[Kind::Vector, Kind::Map], "clojure.lang.ITransientAssociative", |coll| {
            if crate::collections::in_place::assoc(coll, k, v) {
                return Edited::InPlace;
            }
            Edited::New(crate::collections::clorus_assoc(coll, k, v))
        })
    }
}

/// `(dissoc! t k)`. Borrows its arguments.
///
/// # Safety
///
/// `t` and `k` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient_dissoc(t: *mut Value, k: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Map], "clojure.lang.ITransientMap", |coll| Edited::New(crate::collections::map_ops::clorus_map_dissoc(coll, k))) }
}

/// `(disj! t x)`. Borrows its arguments.
///
/// # Safety
///
/// `t` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient_disj(t: *mut Value, x: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Set], "clojure.lang.ITransientSet", |coll| Edited::New(crate::set::clorus_set_disj(coll, x))) }
}

/// `(pop! t)`. Borrows `t`.
///
/// # Safety
///
/// `t` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_transient_pop(t: *mut Value) -> *mut Value {
    unsafe { edit(t, &[Kind::Vector], "clojure.lang.ITransientVector", |coll| Edited::New(crate::vector::clorus_vector_pop(coll))) }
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
    let coll = unsafe { contents(this) }?;
    let result = read(coll);
    unsafe { clorus_release(coll) };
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
        unsafe { reading(this, |coll| crate::interfaces::count(coll)) }
    }
}

impl Indexed for TransientType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        if unsafe { transient_of(this) }.expect("a transient").kind != Kind::Vector {
            return Err(unsafe { crate::interfaces::nth_not_supported(this) });
        }
        unsafe { reading(this, |coll| crate::interfaces::nth(coll, index)) }
    }
}

impl ILookup for TransientType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        unsafe { reading(this, |coll| crate::interfaces::get(coll, key)) }
    }
}

impl ContainsKey for TransientType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        unsafe { reading(this, |coll| crate::interfaces::contains(coll, key)) }
    }
}
