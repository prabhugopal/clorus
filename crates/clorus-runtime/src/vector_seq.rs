//! A non-copying sequence cursor over an immutable vector.
//!
//! Repeated `(rest vector)` must not materialize a shorter vector at each
//! step: lazy transforms take one rest step per element, and copying makes
//! them quadratic. This cursor retains its backing vector and advances only
//! an offset, keeping each sequence step O(1).

use crate::value::{clorus_release, clorus_retain, Value};
use crate::vector::PersistentVector;

pub(crate) struct VectorSeq {
    vector: *mut Value,
    offset: u64,
}

impl VectorSeq {
    pub(crate) unsafe fn new(vector: *mut Value, offset: u64) -> Self {
        unsafe { clorus_retain(vector) };
        Self { vector, offset }
    }

    pub(crate) unsafe fn count(&self) -> u64 {
        let vector = unsafe { (*self.vector).as_ptr() } as *mut PersistentVector;
        (unsafe { (*vector).count() }).saturating_sub(self.offset)
    }

    pub(crate) unsafe fn nth(&self, index: u64) -> *mut Value {
        if index >= unsafe { self.count() } {
            Value::nil()
        } else {
            let vector = unsafe { (*self.vector).as_ptr() } as *mut PersistentVector;
            unsafe { PersistentVector::nth(vector, self.offset + index) }
        }
    }

    pub(crate) fn backing(&self) -> *mut Value {
        self.vector
    }

    pub(crate) fn next_offset(&self) -> u64 {
        self.offset.saturating_add(1)
    }
}

impl Drop for VectorSeq {
    fn drop(&mut self) {
        unsafe { clorus_release(self.vector) }
    }
}

/// The value of a `& rest` parameter, as Clojure: nil for no arguments,
/// otherwise a seq over them. Takes ownership of `args` (a vector).
///
/// # Safety
///
/// `args` is a live value (`args` may be null). It takes the caller's reference to `args`:
/// see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rest_seq(args: *mut Value) -> *mut Value {
    if args.is_null() || unsafe { crate::collections::clorus_count(args) } == 0 {
        if !args.is_null() {
            unsafe { clorus_release(args) };
        }
        return Value::nil();
    }
    let sequence = unsafe { Value::from_vector_seq(args, 0) };
    unsafe { clorus_release(args) };
    sequence
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{Counted, IPersistentCollection, ISeq, Indexed, Raises, Seqable, ValueType};

/// A seq over a vector's items from an offset, Clojure's APersistentVector$Seq
/// (which is also counted and, here, indexed).
pub(crate) struct VectorSeqType;
pub(crate) static VECTOR_SEQ: VectorSeqType = VectorSeqType;

impl crate::interfaces::IObj for VectorSeqType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let sequence = unsafe { &*(*this).as_vector_seq() };
        Ok(unsafe { Value::from_vector_seq(sequence.vector, sequence.offset) })
    }
}

unsafe fn cursor<'a>(this: *mut Value) -> &'a VectorSeq {
    unsafe { &*(*this).as_vector_seq() }
}

impl ValueType for VectorSeqType {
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
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn crate::interfaces::IReduceInit> {
        Some(self)
    }
    fn chunked(&self) -> Option<&dyn crate::interfaces::IChunkedSeq> {
        Some(self)
    }
    fn idrop(&self) -> Option<&dyn crate::interfaces::IDrop> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl crate::interfaces::IDrop for VectorSeqType {
    unsafe fn drop(&self, this: *mut Value, n: u64) -> Raises<*mut Value> {
        let c = unsafe { cursor(this) };
        Ok(if n < unsafe { c.count() } { unsafe { Value::from_vector_seq(c.backing(), c.offset + n) } } else { Value::nil() })
    }
}

impl crate::interfaces::IChunkedSeq for VectorSeqType {
    /// The rest of the leaf (or tail) the seq is in, read in place, as
    /// Clojure's `PersistentVector$ChunkedSeq`.
    unsafe fn chunked_first(&self, this: *mut Value) -> Raises<*mut Value> {
        let c = unsafe { cursor(this) };
        let vector = unsafe { (*c.backing()).as_ptr() } as *mut PersistentVector;
        Ok(unsafe { crate::chunk::of_run(c.backing(), PersistentVector::chunk_at(vector, c.offset)) })
    }
    unsafe fn chunked_more(&self, this: *mut Value) -> Raises<*mut Value> {
        let c = unsafe { cursor(this) };
        let vector = unsafe { (*c.backing()).as_ptr() } as *mut PersistentVector;
        let next = c.offset + unsafe { PersistentVector::chunk_at(vector, c.offset) }.len() as u64;
        Ok(if next < unsafe { (*vector).count() } { unsafe { Value::from_vector_seq(c.backing(), next) } } else { crate::list::clorus_list_empty() })
    }
}

impl Seqable for VectorSeqType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(if unsafe { cursor(this).count() } == 0 { Value::nil() } else { unsafe { crate::interfaces::retained(this) } })
    }
}

impl ISeq for VectorSeqType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { cursor(this).nth(0) })
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let c = unsafe { cursor(this) };
        Ok(if unsafe { c.count() } <= 1 {
            crate::list::clorus_list_empty()
        } else {
            unsafe { Value::from_vector_seq(c.backing(), c.next_offset()) }
        })
    }
}

impl Counted for VectorSeqType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { cursor(this).count() } as i64)
    }
}

impl Indexed for VectorSeqType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let c = unsafe { cursor(this) };
        Ok((0..unsafe { c.count() } as i64).contains(&index).then(|| unsafe { c.nth(index as u64) }))
    }
}

impl IPersistentCollection for VectorSeqType {
    /// Onto a seq, conj adds at the front.
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::seq_node::cons_result(item, this) }
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::list::clorus_list_empty())
    }
}

impl crate::interfaces::IReduceInit for VectorSeqType {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        let c = unsafe { cursor(this) };
        let vector = unsafe { (*c.backing()).as_ptr() } as *mut PersistentVector;
        unsafe { PersistentVector::reduce_from(vector, c.offset.min((*vector).count()), f, init, reduced) }
    }
}
