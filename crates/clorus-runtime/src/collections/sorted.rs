//! Sorted maps and sets, as Clojure's `sorted-map`, `sorted-set`, their
//! `-by` forms, `sorted?`, `rseq` and the ordered seeks `subseq` and
//! `rsubseq` build on. A sorted map is a map in sorted mode (see
//! crate::map), and a sorted set the set of a sorted map, so every other
//! map and set function works on them unchanged.

use crate::map::ClorusHashMap;
use crate::set::ClorusHashSet;
use crate::value::{Value, ValueTag};

/// An empty sorted map, ordered by the comparator `by` (borrowed), or by
/// `compare` when it is nil.
///
/// # Safety
///
/// `by` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sorted_map(by: *mut Value) -> *mut Value {
    Value::from_ptr(ValueTag::HashMap, ClorusHashMap::empty_sorted(by) as *mut u8)
}

/// An empty sorted set, ordered by the comparator `by` (borrowed), or by
/// `compare` when it is nil.
///
/// # Safety
///
/// `by` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sorted_set(by: *mut Value) -> *mut Value {
    Value::from_ptr(ValueTag::HashSet, ClorusHashSet::empty_sorted(by) as *mut u8)
}

/// The map a sorted map or set is, and whether its seq gives map entries.
pub(crate) unsafe fn sorted_map_of<'a>(coll: *mut Value) -> Option<(&'a ClorusHashMap, bool)> {
    if coll.is_null() {
        return None;
    }
    let (map, as_map) = match unsafe { crate::value::tag_of(coll) } {
        ValueTag::HashMap => (unsafe { &*((*coll).as_ptr() as *const ClorusHashMap) }, true),
        ValueTag::HashSet => (unsafe { (*((*coll).as_ptr() as *const ClorusHashSet)).as_map() }, false),
        _ => return None,
    };
    map.is_sorted().then_some((map, as_map))
}

/// `a` and `b` ordered as the sorted collection `coll` orders its keys:
/// negative, zero or positive. Borrows its arguments.
///
/// # Safety
///
/// `coll`, `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sorted_compare(coll: *mut Value, a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe {
        match sorted_map_of(coll).and_then(|(map, _)| map.sorted_compare(a, b)) {
            Some(Ok(order)) => Value::long(order),
            Some(Err(e)) => e,
            None => crate::protocols::cast_error(coll, "clojure.lang.Sorted"),
        }
    }
}

/// The seq of a sorted collection's entries (map entries, or a set's
/// elements) in key order or reverse, from `from` on when it is given (as
/// a one-element vector, so that nil can be a key); nil when there are
/// none. Raises for a collection that is not sorted, as Clojure's `rseq`
/// and `subseq` do, and when `from` does not order with the keys.
/// Borrows its arguments.
///
/// # Safety
///
/// `coll`, `ascending` and `from` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sorted_seq(coll: *mut Value, ascending: *mut Value, from: *mut Value) -> *mut Value {
    let Some((map, as_map)) = (unsafe { sorted_map_of(coll) }) else {
        return crate::protocols::cast_error(coll, "clojure.lang.Sorted");
    };
    let ascending = unsafe { crate::value::clorus_is_truthy(ascending) } != 0;
    let from = (!from.is_null() && unsafe { crate::value::tag_of(from) } == ValueTag::Vector).then(|| {
        unsafe { crate::vector::PersistentVector::nth((*from).as_ptr() as *mut crate::vector::PersistentVector, 0) }
    });
    let entries = map.sorted_entries(ascending, from).expect("a sorted map");
    if let Some(key) = from {
        unsafe { crate::value::clorus_release(key) };
    }
    match entries {
        Err(e) => e,
        Ok(entries) if entries.is_empty() => Value::nil(),
        Ok(entries) => {
            let items: Vec<*mut Value> = entries
                .iter()
                .map(|&(k, v)| if as_map { unsafe { crate::collections::map_entry(k, v) } } else { unsafe { crate::interfaces::retained(k) } })
                .collect();
            let seq = unsafe { crate::interfaces::list_seq(&items) };
            crate::value::release_all(items);
            seq
        }
    }
}
