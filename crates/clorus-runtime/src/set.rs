//! Persistent hash set for Clorus.
//!
//! As Clojure's `PersistentHashSet`, a set is a hash map from each element
//! to itself: it shares `ClorusHashMap`'s trie (and so its iteration order,
//! which is Clojure's), in the map's always-hashed mode. `conj`/`disj` never
//! mutate an existing set: every update returns a new set, sharing
//! unrelated subtrees.

use crate::map::ClorusHashMap;
use crate::value::{Value, ValueTag};

/// Persistent hash set: the map of each element to itself.
#[repr(transparent)]
pub struct ClorusHashSet(ClorusHashMap);

impl ClorusHashSet {
    fn of(map: *mut ClorusHashMap) -> *mut Self {
        map as *mut Self
    }

    fn map(set: *const Self) -> *const ClorusHashMap {
        set as *const ClorusHashMap
    }

    pub fn empty() -> *mut Self {
        Self::of(ClorusHashMap::empty_hashed())
    }

    /// An empty sorted set, ordered by the comparator `by` (borrowed), or
    /// by `compare` when it is nil: the set of a sorted map.
    pub(crate) fn empty_sorted(by: *mut Value) -> *mut Self {
        Self::of(ClorusHashMap::empty_sorted(by))
    }

    /// The map of each element to itself that this set is.
    pub(crate) fn as_map(&self) -> &ClorusHashMap {
        &self.0
    }

    /// Return a new set with `val` added. Does not modify `set`. A sorted
    /// set raises when `val` does not order with its elements.
    pub(crate) unsafe fn conj(set: *const Self, val: *mut Value) -> Result<*mut Self, *mut Value> {
        // A set already holding an equal element is unchanged, and keeps
        // that element, as Clojure's.
        if unsafe { (*set).0.lookup(val) }?.is_some() {
            unsafe { (*set).0.retain() };
            return Ok(set as *mut Self);
        }
        (unsafe { ClorusHashMap::assoc(Self::map(set), val, val) }).map(Self::of)
    }

    /// Return a new set without `val`. Does not modify `set`.
    pub(crate) unsafe fn disj(set: *const Self, val: *mut Value) -> Result<*mut Self, *mut Value> {
        (unsafe { ClorusHashMap::dissoc(Self::map(set), val, None) }).map(Self::of)
    }

    /// Whether `val` is in the set; for a sorted set, the exception when it
    /// does not order with the elements.
    pub(crate) fn lookup(&self, val: *mut Value) -> Result<bool, *mut Value> {
        self.0.lookup(val).map(|found| found.is_some())
    }

    pub fn contains(&self, val: *mut Value) -> bool {
        self.0.get_entry(val).is_some()
    }

    pub fn count(&self) -> u64 {
        self.0.count()
    }

    /// All values in the set, in its order (Clojure's). Borrowed.
    pub fn values(&self) -> Vec<*mut Value> {
        self.0.entries_iter().into_iter().map(|(k, _)| k).collect()
    }
}

/// Release a hash set and all its contents.
pub(crate) unsafe fn release_set(set: *mut ClorusHashSet) {
    unsafe { crate::map::release_map(set as *mut ClorusHashMap) };
}

// ========================================
// FFI exports for LLVM
// ========================================

/// The set `set_val` holds, if it is one.
unsafe fn set_of(set_val: *mut Value) -> Option<*mut ClorusHashSet> {
    (!set_val.is_null() && unsafe { crate::value::header_of(set_val) }.tag() == ValueTag::HashSet)
        .then(|| unsafe { (*set_val).as_ptr() } as *mut ClorusHashSet)
}

/// Create an empty set
#[no_mangle]
pub extern "C" fn clorus_set_empty() -> *mut Value {
    Value::from_ptr(ValueTag::HashSet, ClorusHashSet::empty() as *mut u8)
}

/// Add a value to a set, returning a new set. `set_val` is left untouched.
///
/// # Safety
///
/// `set_val` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_conj(set_val: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        match set_of(set_val) {
            Some(set) => match ClorusHashSet::conj(set, val) {
                Ok(set) => Value::from_ptr(ValueTag::HashSet, set as *mut u8),
                Err(e) => e,
            },
            None => Value::nil(),
        }
    }
}

/// Remove a value from a set, returning a new set. `set_val` is left
/// untouched.
///
/// # Safety
///
/// `set_val` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_disj(set_val: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        match set_of(set_val) {
            Some(set) => match ClorusHashSet::disj(set, val) {
                Ok(set) => crate::value::keeping_meta(set_val, Value::from_ptr(ValueTag::HashSet, set as *mut u8)),
                Err(e) => e,
            },
            None if set_val.is_null() || crate::value::header_of(set_val).tag() == ValueTag::Nil => Value::nil(),
            None => crate::error::cast(set_val, "clojure.lang.IPersistentSet"),
        }
    }
}

/// Check if a set contains a value
///
/// # Safety
///
/// `set_val` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_contains(set_val: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        match set_of(set_val).map(|set| (*set).lookup(val)) {
            Some(Ok(found)) => Value::boolean(found),
            Some(Err(e)) => e,
            None => Value::boolean(false),
        }
    }
}

/// Get the count of elements in a set
///
/// # Safety
///
/// `set_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_count(set_val: *mut Value) -> u64 {
    unsafe { set_of(set_val).map_or(0, |set| (*set).count()) }
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{retained, ContainsKey, Counted, ILookup, IPersistentCollection, Raises, Seqable, ValueType};

/// A set: hash, array or sorted.
pub(crate) struct SetType;
pub(crate) static SET: SetType = SetType;

impl crate::interfaces::IObj for SetType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let set = unsafe { (*this).as_ptr() } as *mut ClorusHashSet;
        unsafe { (*set).0.retain() };
        Ok(Value::from_ptr(ValueTag::HashSet, set as *mut u8))
    }
}

unsafe fn this_set<'a>(this: *mut Value) -> &'a ClorusHashSet {
    unsafe { &*((*this).as_ptr() as *const ClorusHashSet) }
}

impl ValueType for SetType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
    fn contains(&self) -> Option<&dyn ContainsKey> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
}

impl Seqable for SetType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { crate::interfaces::list_seq(&this_set(this).values()) })
    }
}

impl Counted for SetType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { this_set(this) }.count() as i64)
    }
}

impl ILookup for SetType {
    /// The item itself when the set has it.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(unsafe { this_set(this) }.lookup(key)?.then(|| unsafe { retained(key) }))
    }
}

impl ContainsKey for SetType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        (unsafe { this_set(this) }).lookup(key)
    }
}

impl IPersistentCollection for SetType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        let set = unsafe { ClorusHashSet::conj(this_set(this), item) }?;
        Ok(Value::from_ptr(ValueTag::HashSet, set as *mut u8))
    }
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(Value::from_ptr(ValueTag::HashSet, unsafe { this_set(this) }.as_map().empty_like() as *mut u8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_set() {
        let set = clorus_set_empty();
        unsafe {
            assert_eq!(crate::value::header_of(set).tag(), ValueTag::HashSet);
            let set_ptr = (*set).as_ptr() as *mut ClorusHashSet;
            assert_eq!((*set_ptr).count(), 0);
        }
        unsafe { crate::value::clorus_release(set) };
    }

    #[test]
    fn test_set_conj() {
        let set = clorus_set_empty();
        let val1 = Value::double(42.0);
        let val2 = Value::double(43.0);

        let set2 = unsafe { clorus_set_conj(set, val1) };
        let set3 = unsafe { clorus_set_conj(set2, val2) };

        unsafe {
            let set_ptr = (*set3).as_ptr() as *mut ClorusHashSet;
            assert_eq!((*set_ptr).count(), 2);
            assert!((*set_ptr).contains(val1));
            assert!((*set_ptr).contains(val2));
        }

        unsafe { crate::value::clorus_release(set) };
        unsafe { crate::value::clorus_release(set2) };
        unsafe { crate::value::clorus_release(set3) };
        unsafe { crate::value::clorus_release(val1) };
        unsafe { crate::value::clorus_release(val2) };
    }

    #[test]
    fn test_set_contains() {
        let set = clorus_set_empty();
        let val = Value::double(42.0);

        let contains_before = unsafe { clorus_set_contains(set, val) };
        unsafe {
            assert!(!(*contains_before).as_bool());
        }

        let set2 = unsafe { clorus_set_conj(set, val) };
        let contains_after = unsafe { clorus_set_contains(set2, val) };
        unsafe {
            assert!((*contains_after).as_bool());
        }

        unsafe { crate::value::clorus_release(set) };
        unsafe { crate::value::clorus_release(set2) };
        unsafe { crate::value::clorus_release(val) };
        unsafe { crate::value::clorus_release(contains_before) };
        unsafe { crate::value::clorus_release(contains_after) };
    }

    #[test]
    fn test_conj_does_not_mutate_original() {
        let set1 = clorus_set_empty();
        let val = Value::double(1.0);

        let set2 = unsafe { clorus_set_conj(set1, val) };

        {
            let set1_ptr = unsafe { (*set1).as_ptr() } as *mut ClorusHashSet;
            let set2_ptr = unsafe { (*set2).as_ptr() } as *mut ClorusHashSet;
            unsafe { assert_eq!((*set1_ptr).count(), 0); }
            unsafe { assert_eq!((*set2_ptr).count(), 1); }
            unsafe { assert!(!(*set1_ptr).contains(val)); }
            unsafe { assert!((*set2_ptr).contains(val)); }

            unsafe { crate::value::clorus_release(set1) };
            unsafe { crate::value::clorus_release(set2) };
            unsafe { crate::value::clorus_release(val) };
        }
    }

    #[test]
    fn test_disj_does_not_mutate_original() {
        let set = clorus_set_empty();
        let val1 = Value::double(1.0);
        let val2 = Value::double(2.0);

        let set1 = unsafe { clorus_set_conj(set, val1) };
        let set2 = unsafe { clorus_set_conj(set1, val2) };
        let set3 = unsafe { clorus_set_disj(set2, val1) };

        {
            let set2_ptr = unsafe { (*set2).as_ptr() } as *mut ClorusHashSet;
            let set3_ptr = unsafe { (*set3).as_ptr() } as *mut ClorusHashSet;
            unsafe { assert_eq!((*set2_ptr).count(), 2); }
            unsafe { assert!((*set2_ptr).contains(val1)); }
            unsafe { assert_eq!((*set3_ptr).count(), 1); }
            unsafe { assert!(!(*set3_ptr).contains(val1)); }
            unsafe { assert!((*set3_ptr).contains(val2)); }

            unsafe { crate::value::clorus_release(set) };
            unsafe { crate::value::clorus_release(set1) };
            unsafe { crate::value::clorus_release(set2) };
            unsafe { crate::value::clorus_release(set3) };
            unsafe { crate::value::clorus_release(val1) };
            unsafe { crate::value::clorus_release(val2) };
        }
    }

    #[test]
    fn disj_is_persistent_down_to_empty_and_back() {
        let n = 200i64;
        let mut versions = vec![ClorusHashSet::empty()];
        for i in 0..n {
            let v = Value::long(i);
            versions.push(unsafe { ClorusHashSet::conj(*versions.last().unwrap(), v) }.unwrap());
            unsafe { crate::value::clorus_release(v) };
        }
        for i in 0..n {
            let v = Value::long(i);
            versions.push(unsafe { ClorusHashSet::disj(*versions.last().unwrap(), v) }.unwrap());
            unsafe { crate::value::clorus_release(v) };
        }
        // Each version still holds exactly what it held when made.
        for (at, set) in versions.iter().enumerate() {
            let expected = if at as i64 <= n { at as i64 } else { 2 * n - at as i64 };
            unsafe { assert_eq!((**set).count(), expected as u64); }
        }
        let empty = *versions.last().unwrap();
        let v = Value::long(7);
        let again = unsafe { ClorusHashSet::conj(empty, v) }.unwrap();
        unsafe { assert!((*again).contains(v)); }
        unsafe { assert!(!(*empty).contains(v)); }
        unsafe { crate::value::clorus_release(v) };
        unsafe { release_set(again) };
        for set in versions {
            unsafe { release_set(set) };
        }
    }
}
