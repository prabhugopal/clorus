//! Persistent List implementation
//!
//! A simple singly-linked list with structural sharing.
//! Based on Okasaki's "Purely Functional Data Structures" Chapter 2.

use crate::value::{Value, ValueTag};
use std::sync::atomic::{AtomicU64, Ordering};
use std::ptr::null_mut;

/// A node in a persistent list
///
/// Each node contains a value and a pointer to the rest of the list.
/// Nodes are reference counted for memory management.
#[repr(C)]
pub struct ListNode {
    /// Reference count for this node
    refcount: AtomicU64,
    /// The value at this position
    head: *mut Value,
    /// The rest of the list (may be null for empty list)
    tail: *mut ListNode,
    /// The number of items from this node to the end, so a list counts
    /// itself in constant time, as Clojure's does.
    count: u64,
}

impl ListNode {
    /// Create a new list node
    fn new(head: *mut Value, tail: *mut ListNode) -> *mut Self {
        // Retain head value
        if !head.is_null() {
            unsafe { crate::value::header_of(head).retain(); }
        }

        // Retain tail
        if !tail.is_null() {
            unsafe {
                (*tail).refcount.fetch_add(1, Ordering::Relaxed);
            }
        }

        let count = if tail.is_null() { 1 } else { unsafe { (*tail).count + 1 } };
        let node = Box::new(ListNode {
            refcount: AtomicU64::new(1),
            head,
            tail,
            count,
        });

        Box::into_raw(node)
    }

    #[cfg(test)]
    fn refcount(&self) -> u64 {
        self.refcount.load(Ordering::Relaxed)
    }
}

/// Persistent List
///
/// Implemented as a singly-linked list.
/// Operations:
/// - cons: O(1) - add element to front
/// - first: O(1) - get first element
/// - rest: O(1) - get all but first element
/// - count: O(n) - count elements (could cache this)
pub struct PersistentList {
    /// Pointer to first node (null for empty list)
    head: *mut ListNode,
}

impl PersistentList {
    /// Create an empty list
    pub fn empty() -> Self {
        PersistentList { head: null_mut() }
    }

    /// Check if list is empty
    pub fn is_empty(&self) -> bool {
        self.head.is_null()
    }

    /// Add element to front of list (cons)
    ///
    /// Returns a new list sharing the tail.
    /// O(1) time, O(1) space.
    pub fn cons(&self, value: *mut Value) -> Self {
        PersistentList {
            head: ListNode::new(value, self.head),
        }
    }

    /// Get first element
    ///
    /// Returns null for empty list.
    pub fn first(&self) -> *mut Value {
        if self.head.is_null() {
            null_mut()
        } else {
            unsafe { (*self.head).head }
        }
    }

    /// Get rest of list (all but first)
    ///
    /// Returns empty list for empty or single-element list.
    pub fn rest(&self) -> Self {
        if self.head.is_null() {
            PersistentList::empty()
        } else {
            unsafe {
                let tail = (*self.head).tail;
                if !tail.is_null() {
                    (*tail).refcount.fetch_add(1, Ordering::Relaxed);
                }
                PersistentList { head: tail }
            }
        }
    }

    /// Count elements in list
    ///
    /// O(n) operation - walks the entire list.
    pub fn count(&self) -> u64 {
        if self.head.is_null() { 0 } else { unsafe { (*self.head).count } }
    }
}

impl Clone for PersistentList {
    fn clone(&self) -> Self {
        if !self.head.is_null() {
            unsafe {
                (*self.head).refcount.fetch_add(1, Ordering::Relaxed);
            }
        }
        PersistentList { head: self.head }
    }
}

impl Drop for PersistentList {
    fn drop(&mut self) {
        if !self.head.is_null() {
            unsafe {
                release_list(self.head);
            }
        }
    }
}

/// A list's hash: ordered, as every sequential collection's.
pub(crate) unsafe fn list_hash(list: *mut PersistentList) -> i32 {
    let mut hash = crate::hash::Ordered::new();
    let mut node = if list.is_null() { std::ptr::null_mut() } else { unsafe { (*list).head } };
    while !node.is_null() {
        hash.add(unsafe { (*node).head });
        node = unsafe { (*node).tail };
    }
    hash.finish()
}

/// Release a list node, freeing it, and each following node it held the
/// last reference to, once unreferenced. A loop, not recursion, so freeing
/// a long list takes constant stack.
pub(crate) unsafe fn release_list(mut node: *mut ListNode) {
    while !node.is_null() {
        if !crate::value::last_reference(unsafe { &(*node).refcount }) {
            return;
        }
        let ListNode { head, tail, .. } = *unsafe { Box::from_raw(node) };
        unsafe { crate::value::clorus_release(head) };
        node = tail;
    }
}

// FFI functions for LLVM-generated code

/// Create an empty list
#[no_mangle]
pub extern "C" fn clorus_list_empty() -> *mut Value {
    let list = PersistentList::empty();
    let ptr = Box::into_raw(Box::new(list)) as *mut u8;
    Value::from_ptr(ValueTag::List, ptr)
}

/// Add element to front of list (cons)
///
/// # Safety
///
/// `list_val` and `elem` are live values (`list_val` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_list_cons(list_val: *mut Value, elem: *mut Value) -> *mut Value {
    if list_val.is_null() {
        // Create single-element list
        let empty = PersistentList::empty();
        let new_list = empty.cons(elem);
        let new_ptr = Box::into_raw(Box::new(new_list)) as *mut u8;
        return Value::from_ptr(ValueTag::List, new_ptr);
    }

    {
        // Check if it's nil
        if unsafe { crate::value::header_of(list_val) }.tag() == ValueTag::Nil {
            // Create single-element list
            let empty = PersistentList::empty();
            let new_list = empty.cons(elem);
            let new_ptr = Box::into_raw(Box::new(new_list)) as *mut u8;
            return Value::from_ptr(ValueTag::List, new_ptr);
        }

        if unsafe { crate::value::header_of(list_val) }.tag() != ValueTag::List {
            // `cons` works on any seq-able collection (vector, set, map,
            // ...), not just lists -- (*list_val).as_ptr() is only a valid
            // PersistentList* when the tag actually is List; blindly
            // reinterpreting a PersistentVector's (or any other type's)
            // internal pointer as a PersistentList corrupts memory the
            // instant its fields are read (confirmed: `(cons 1 [2 3])`
            // segfaulted). Build the result generically instead, via the
            // same polymorphic clorus_count/clorus_nth every other
            // cross-type sequence op (see collections/concat.rs) already
            // uses, so it works for whatever collection type shows up.
            let count = unsafe { crate::collections::clorus_count(list_val) };
            let mut result = PersistentList::empty();
            for i in (0..count).rev() {
                let item = crate::collections::clorus_nth(list_val, i);
                result = result.cons(item);
                if !item.is_null() {
                    unsafe { crate::value::clorus_release(item) };
                }
            }
            result = result.cons(elem);
            let new_ptr = Box::into_raw(Box::new(result)) as *mut u8;
            return Value::from_ptr(ValueTag::List, new_ptr);
        }

        let list_ptr = unsafe { (*list_val).as_ptr() } as *mut PersistentList;
        let list = unsafe { &*list_ptr };

        let new_list = list.cons(elem);
        let new_ptr = Box::into_raw(Box::new(new_list)) as *mut u8;
        Value::from_ptr(ValueTag::List, new_ptr)
    }
}

/// Get first element of list
///
/// # Safety
///
/// `list_val` is a live value (`list_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_list_first(list_val: *mut Value) -> *mut Value {
    if list_val.is_null() {
        return Value::nil();
    }

    {
        let list_ptr = unsafe { (*list_val).as_ptr() } as *mut PersistentList;
        let list = unsafe { &*list_ptr };

        let first = list.first();
        if first.is_null() {
            Value::nil()
        } else {
            // Retain before returning
            (unsafe { crate::value::header_of(first) }).retain();
            first
        }
    }
}

/// Get rest of list (all but first)
///
/// # Safety
///
/// `list_val` is a live value (`list_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_list_rest(list_val: *mut Value) -> *mut Value {
    if list_val.is_null() {
        return clorus_list_empty();
    }

    unsafe {
        let list_ptr = (*list_val).as_ptr() as *mut PersistentList;
        let list = &*list_ptr;

        let rest = list.rest();
        let rest_ptr = Box::into_raw(Box::new(rest)) as *mut u8;
        Value::from_ptr(ValueTag::List, rest_ptr)
    }
}

/// Count elements in list
///
/// # Safety
///
/// `list_val` is a live value (`list_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_list_count(list_val: *mut Value) -> u64 {
    if list_val.is_null() {
        return 0;
    }

    unsafe {
        let list_ptr = (*list_val).as_ptr() as *mut PersistentList;
        let list = &*list_ptr;
        list.count()
    }
}

/// Converts any seq-able collection (vector, list, ...) into a real list,
/// preserving element order. Used by syntax-quote codegen: unquote-splicing
/// is only implemented in terms of vector-building (clorus_concat), so a
/// `` `(1 ~@xs 4) `` accumulates as a vector throughout and gets converted to
/// a real list at the very end, via the same generic clorus_count/clorus_nth
/// polymorphic accessors used elsewhere for cross-type sequence ops.
///
/// # Safety
///
/// `coll_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_to_list(coll_val: *mut Value) -> *mut Value {
    let count = unsafe { crate::collections::clorus_count(coll_val) };
    let mut result = PersistentList::empty();
    for i in (0..count).rev() {
        let item = crate::collections::clorus_nth(coll_val, i);
        result = result.cons(item);
        if !item.is_null() {
            unsafe { crate::value::clorus_release(item) };
        }
    }
    let new_ptr = Box::into_raw(Box::new(result)) as *mut u8;
    Value::from_ptr(ValueTag::List, new_ptr)
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{Counted, IPersistentCollection, ISeq, ILookup, Raises, Seqable, ValueType};

/// nil: the empty seq, with no items, keys or count.
pub(crate) struct NilType;
pub(crate) static NIL: NilType = NilType;

impl ValueType for NilType {
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
}

impl Seqable for NilType {
    unsafe fn seq(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(Value::nil())
    }
}

impl Counted for NilType {
    unsafe fn count(&self, _this: *mut Value) -> Raises<i64> {
        Ok(0)
    }
}

impl ILookup for NilType {
    unsafe fn val_at(&self, _this: *mut Value, _key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(None)
    }
}

/// A list, Clojure's PersistentList: its own seq.
pub(crate) struct ListType;
pub(crate) static LIST: ListType = ListType;

impl crate::interfaces::IObj for ListType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let list = unsafe { &*((*this).as_ptr() as *const PersistentList) };
        if !list.head.is_null() {
            unsafe { (*list.head).refcount.fetch_add(1, Ordering::Relaxed) };
        }
        let shared = Box::into_raw(Box::new(PersistentList { head: list.head }));
        Ok(Value::from_ptr(ValueTag::List, shared as *mut u8))
    }
}

unsafe fn list_of<'a>(this: *mut Value) -> &'a PersistentList {
    unsafe { &*((*this).as_ptr() as *const PersistentList) }
}

impl ValueType for ListType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl Seqable for ListType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(if unsafe { list_of(this) }.is_empty() { Value::nil() } else { unsafe { crate::interfaces::retained(this) } })
    }
}

impl ISeq for ListType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { clorus_list_first(this) })
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { clorus_list_rest(this) })
    }
}

impl Counted for ListType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { list_of(this) }.count() as i64)
    }
}

impl IPersistentCollection for ListType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { clorus_list_cons(this, item) })
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(clorus_list_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    #[test]
    fn test_empty_list() {
        let list = PersistentList::empty();
        assert!(list.is_empty());
        assert_eq!(list.count(), 0);
        assert!(list.first().is_null());
    }

    #[test]
    fn test_cons() {
        let list = PersistentList::empty();

        let val1 = Value::double(1.0);
        let list1 = list.cons(val1);
        assert!(!list1.is_empty());
        assert_eq!(list1.count(), 1);

        let val2 = Value::double(2.0);
        let list2 = list1.cons(val2);
        assert_eq!(list2.count(), 2);

        // Original list still empty
        assert!(list.is_empty());
    }

    #[test]
    fn test_first_rest() {
        let list = PersistentList::empty();

        let val1 = Value::double(1.0);
        let val2 = Value::double(2.0);
        let val3 = Value::double(3.0);

        let list = list.cons(val3).cons(val2).cons(val1);
        // List is now [1, 2, 3]

        {
            unsafe { assert_eq!((*list.first()).as_double(), 1.0); }

            let rest = list.rest();
            unsafe { assert_eq!((*rest.first()).as_double(), 2.0); }

            let rest2 = rest.rest();
            unsafe { assert_eq!((*rest2.first()).as_double(), 3.0); }

            let rest3 = rest2.rest();
            assert!(rest3.is_empty());
        }
    }

    #[test]
    fn test_structural_sharing() {
        let list1 = PersistentList::empty();

        let val1 = Value::double(1.0);
        let val2 = Value::double(2.0);
        let val3 = Value::double(3.0);

        let list1 = list1.cons(val1).cons(val2);
        // list1 = [2, 1]

        let list2 = list1.cons(val3);
        // list2 = [3, 2, 1]

        // Both lists should share the [2, 1] tail
        // Verify by checking refcount on shared nodes
        unsafe {
            // The tail of list2 should be list1's head
            assert_eq!((*list2.head).tail, list1.head);

            // The shared node should have refcount > 1
            assert!((*list1.head).refcount() >= 1);
        }
    }

    #[test]
    fn test_ffi_functions() {
        let empty = clorus_list_empty();
        assert_eq!(unsafe { clorus_list_count(empty) }, 0);

        let val1 = Value::double(42.0);
        let list1 = unsafe { clorus_list_cons(empty, val1) };
        assert_eq!(unsafe { clorus_list_count(list1) }, 1);

        let first = unsafe { clorus_list_first(list1) };
        unsafe {
            assert_eq!((*first).as_double(), 42.0);
        }

        // Clean up
        unsafe { crate::value::clorus_release(empty) };
        unsafe { crate::value::clorus_release(list1) };
        unsafe { crate::value::clorus_release(first) };
    }
}
