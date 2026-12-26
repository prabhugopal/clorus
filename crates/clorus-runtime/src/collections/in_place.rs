//! Changing a collection in place when nothing else refers to it. Two
//! callers hold such a reference: a transient after its first edit, and
//! compiled code at a local's last read, which hands `conj` and `assoc` the
//! local's only reference instead of lending it (codegen's `last_use`). A
//! collection anything else refers to, a sorted one, a record's fields or a
//! typed vector is never changed: those take the persistent path.
//!
//! In place or not, the result is the one the persistent operation gives;
//! only the copy is saved.

use crate::value::{clorus_release, Value, ValueTag};

/// Add `x` to `coll` in place, as `conj` would, when `coll` is the only
/// reference to it; false (and `coll` untouched) otherwise. Borrows `x`.
pub(crate) unsafe fn conj(coll: *mut Value, x: *mut Value) -> bool {
    if let Some(vector) = unsafe { crate::vector::owned_only(coll) } {
        unsafe { crate::vector::PersistentVector::conj_mut(vector, x) };
        return true;
    }
    // A map takes a [key value] pair; anything else (a map of entries, a
    // vector of another size) takes the persistent path, with its errors.
    if unsafe { crate::value::tag_of(coll) } == ValueTag::HashMap
        && !x.is_null()
        && unsafe { crate::value::tag_of(x) } == ValueTag::Vector
        && unsafe { crate::vector::clorus_vector_count(x) } == 2
    {
        if let Some(map) = unsafe { crate::map::owned_only(coll) } {
            let k = unsafe { crate::vector::clorus_vector_nth(x, 0) };
            let v = unsafe { crate::vector::clorus_vector_nth(x, 1) };
            unsafe { crate::map::ClorusHashMap::assoc_mut(map, k, v) };
            unsafe { clorus_release(k) };
            unsafe { clorus_release(v) };
            return true;
        }
    }
    // A set already holding an equal element keeps it, as Clojure's.
    if unsafe { crate::value::tag_of(coll) } == ValueTag::HashSet {
        if let Some(set) = unsafe { crate::map::owned_only(coll) } {
            if !unsafe { matches!((*set).lookup(x), Ok(Some(_))) } {
                unsafe { crate::map::ClorusHashMap::assoc_mut(set, x, x) };
            }
            return true;
        }
    }
    false
}

/// Map `k` to `v` in the map `coll` in place, as `assoc` would, when `coll`
/// is the only reference to it; false otherwise. Borrows `k` and `v`.
pub(crate) unsafe fn assoc(coll: *mut Value, k: *mut Value, v: *mut Value) -> bool {
    if coll.is_null() || unsafe { crate::value::tag_of(coll) } != ValueTag::HashMap {
        return false;
    }
    match unsafe { crate::map::owned_only(coll) } {
        Some(map) => {
            unsafe { crate::map::ClorusHashMap::assoc_mut(map, k, if v.is_null() { Value::nil() } else { v }) };
            true
        }
        None => false,
    }
}

/// `(conj coll x)` given the caller's reference to `coll`, which this takes:
/// changed in place when it is the only one. Borrows `x`.
///
/// # Safety
///
/// `coll` and `x` are live values (`coll` may be null). It takes the caller's reference to
/// `coll` and borrows `x`: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_conj_owned(coll: *mut Value, x: *mut Value) -> *mut Value {
    unsafe {
        if !coll.is_null() && conj(coll, x) {
            return coll;
        }
        let result = super::clorus_conj(coll, x);
        clorus_release(coll);
        result
    }
}

/// `(assoc coll k v)` given the caller's reference to `coll`, which this
/// takes: changed in place when it is the only one. Borrows `k` and `v`.
///
/// # Safety
///
/// `coll`, `k` and `v` are live values. It takes the caller's reference to `coll` and
/// borrows `k` and `v`: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_assoc_owned(coll: *mut Value, k: *mut Value, v: *mut Value) -> *mut Value {
    unsafe {
        if assoc(coll, k, v) {
            return coll;
        }
        let result = super::clorus_assoc(coll, k, v);
        clorus_release(coll);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{clorus_equals, clorus_retain};

    unsafe fn vector(items: &[i64]) -> *mut Value {
        let mut v = crate::vector::clorus_vector_empty();
        for &i in items {
            let x = Value::long(i);
            let next = unsafe { crate::vector::clorus_vector_conj(v, x) };
            unsafe { clorus_release(x) };
            unsafe { clorus_release(v) };
            v = next;
        }
        v
    }

    #[test]
    fn an_only_reference_is_changed_in_place() {
        let v = unsafe { vector(&[1, 2]) };
        let x = Value::long(3);
        let result = unsafe { clorus_conj_owned(v, x) };
        assert_eq!(result, v);
        let expected = unsafe { vector(&[1, 2, 3]) };
        unsafe { assert!(clorus_equals(result, expected)); }
        for val in [result, expected, x] {
            unsafe { clorus_release(val) };
        }
    }

    #[test]
    fn a_shared_collection_is_left_as_it_was() {
        let v = unsafe { vector(&[1, 2]) };
        unsafe { clorus_retain(v) }; // another holder
        let x = Value::long(3);
        let result = unsafe { clorus_conj_owned(v, x) };
        assert_ne!(result, v);
        let before = unsafe { vector(&[1, 2]) };
        unsafe { assert!(clorus_equals(v, before)); }
        let after = unsafe { vector(&[1, 2, 3]) };
        unsafe { assert!(clorus_equals(result, after)); }
        for val in [v, result, before, after, x] {
            unsafe { clorus_release(val) };
        }
    }

    #[test]
    fn a_vector_sharing_its_tail_with_an_older_one_keeps_the_older_one_whole() {
        // `older` and `newer` share a tail buffer: `newer` is unique,
        // and adding to it in place must not show in `older`.
        let older = unsafe { vector(&[1, 2]) };
        let x = Value::long(9);
        let newer = unsafe { crate::vector::clorus_vector_conj(older, x) };
        let y = Value::long(10);
        let result = unsafe { clorus_conj_owned(newer, y) };
        let expected_older = unsafe { vector(&[1, 2]) };
        unsafe { assert!(clorus_equals(older, expected_older)); }
        let expected = unsafe { vector(&[1, 2, 9, 10]) };
        unsafe { assert!(clorus_equals(result, expected)); }
        for val in [older, result, expected_older, expected, x, y] {
            unsafe { clorus_release(val) };
        }
    }
}
