//! Lazy seqs, as `lazy-seq` makes them: a body run once, when the seq's
//! items are first asked for.

use crate::once::{Completion, OnceCell};
use crate::value::{clorus_is_exception, clorus_release, Value};

/// A lazy sequence's cell: its thunk runs once, its result normalized to a
/// seq. An exception is not cached: the next force runs the thunk again.
pub(crate) struct LazySeqCell(OnceCell);

impl LazySeqCell {
    pub(crate) unsafe fn new(thunk: *mut Value) -> Self {
        Self(unsafe { OnceCell::new(thunk) })
    }

    pub(crate) fn is_realized(&self) -> bool {
        self.0.is_realized()
    }

    /// The realized seq (owned by the caller), or `Err` when the thunk
    /// forced its own cell.
    pub(crate) unsafe fn force(&self) -> Result<*mut Value, ()> {
        let fill = |result: *mut Value| {
            if unsafe { clorus_is_exception(result) } {
                return Completion::Retry(result);
            }
            // A lazy-seq body returns what `seq` takes: its seq is the
            // lazy seq's, as Clojure's (a string's characters, say).
            let sequence = match unsafe { crate::interfaces::seq(result) } {
                Ok(sequence) => sequence,
                Err(exception) => {
                    unsafe { clorus_release(result) };
                    return Completion::Retry(exception);
                }
            };
            unsafe { clorus_release(result) };
            Completion::Cache(sequence)
        };
        unsafe { self.0.force(fill) }
    }
}

/// Construct a native lazy-sequence value from a zero-arity thunk. This is an
/// internal runtime primitive; the language-level `lazy-seq` form will own its
/// syntax and arity checks.
///
/// # Safety
///
/// `thunk` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_lazy_seq_new(thunk: *mut Value) -> *mut Value {
    unsafe { Value::from_lazy_seq(Box::into_raw(Box::new(LazySeqCell::new(thunk)))) }
}

/// Force one lazy-sequence cell. Recursive realization is an ordinary Clorus
/// exception, never a blocking wait or a poisoned cache entry.
///
/// # Safety
///
/// `value` is a live value (`value` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_lazy_seq_force(value: *mut Value) -> *mut Value {
    if value.is_null() || unsafe { crate::value::tag_of(value) } != crate::value::ValueTag::LazySeq {
        return Value::nil();
    }
    match unsafe { (*value).as_lazy_seq().as_ref().expect("lazy sequence cell missing").force() } {
        Ok(result) => result,
        Err(()) => {
            crate::error::raise(crate::error::Kind::IllegalState, "recursive lazy sequence realization")
        }
    }
}

/// # Safety
///
/// `value` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_lazy_seq_i32(value: *mut Value) -> i32 {
    unsafe {
        (!value.is_null() && crate::value::tag_of(value) == crate::value::ValueTag::LazySeq) as i32
    }
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{IPersistentCollection, Raises, Seqable, ValueType};

/// A lazy seq, Clojure's LazySeq: a seq whose items are realized, once,
/// when first asked for.
pub(crate) struct LazySeqType;
pub(crate) static LAZY_SEQ: LazySeqType = LazySeqType;

/// A lazy seq takes metadata as Clojure's does: realized, its seq is the
/// value that carries it (an empty list when it has no items).
impl crate::interfaces::IObj for LazySeqType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let sequence = unsafe { crate::interfaces::seq(this) }?;
        if unsafe { crate::interfaces::is_nil(sequence) } {
            unsafe { clorus_release(sequence) };
            return Ok(crate::list::clorus_list_empty());
        }
        let shared = match unsafe { crate::interfaces::type_of(sequence) }.iobj() {
            Some(iobj) => unsafe { iobj.share(sequence) },
            None => Err(crate::protocols::cast_error(sequence, "clojure.lang.IObj")),
        };
        unsafe { clorus_release(sequence) };
        shared
    }
}

impl ValueType for LazySeqType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn crate::interfaces::ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl Seqable for LazySeqType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let realized = unsafe { clorus_lazy_seq_force(this) };
        if unsafe { clorus_is_exception(realized) } { Err(realized) } else { Ok(realized) }
    }
}

impl IPersistentCollection for LazySeqType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::seq_node::cons_result(item, this) }
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::list::clorus_list_empty())
    }
}

impl crate::interfaces::ISeq for LazySeqType {
    /// A lazy seq is a seq, as Clojure's: realized for its first item.
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::interfaces::first(this) }
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::interfaces::rest(this) }
    }
}

#[cfg(test)]
mod tests {
    use super::{clorus_is_lazy_seq_i32, clorus_lazy_seq_force, clorus_lazy_seq_new, LazySeqCell};
    use crate::collections::{clorus_first, clorus_rest, clorus_seq};
    use crate::value::{clorus_is_seq, clorus_release};

    #[test]
    fn nil_result_is_cached_and_released_with_the_cell() {
        // A null thunk follows the runtime's normal defensive function
        // call behavior and returns nil. This exercises both cache paths
        // without needing LLVM-generated test code.
        let cell = unsafe { LazySeqCell::new(std::ptr::null_mut()) };
        let first = unsafe { cell.force() }.expect("first force should not recurse");
        let second = unsafe { cell.force() }.expect("cached force should not recurse");
        unsafe { clorus_release(first) };
        unsafe { clorus_release(second) };
        drop(cell);
    }

    #[test]
    fn native_wrapper_forces_and_releases_cached_result() {
        let lazy = unsafe { clorus_lazy_seq_new(std::ptr::null_mut()) };
        assert_eq!(unsafe { clorus_is_lazy_seq_i32(lazy) }, 1);
        assert!(unsafe { clorus_is_seq(lazy) });
        let first = unsafe { clorus_lazy_seq_force(lazy) };
        let second = unsafe { clorus_lazy_seq_force(lazy) };
        unsafe { clorus_release(first) };
        unsafe { clorus_release(second) };
        unsafe { clorus_release(lazy) };
    }

    #[test]
    fn core_sequence_boundary_accepts_an_empty_native_lazy_sequence() {
        let lazy = unsafe { clorus_lazy_seq_new(std::ptr::null_mut()) };
        let seq = unsafe { clorus_seq(lazy) };
        let first = unsafe { clorus_first(lazy) };
        let rest = unsafe { clorus_rest(lazy) };
        unsafe { clorus_release(seq) };
        unsafe { clorus_release(first) };
        unsafe { clorus_release(rest) };
        unsafe { clorus_release(lazy) };
    }
}
