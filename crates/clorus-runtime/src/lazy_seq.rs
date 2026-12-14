//! Internal ownership and realization state for native lazy sequences.
//!
//! This is intentionally not public language surface yet.  The `LazySeq`
//! `ValueTag` wrapper is added only after this cell's lifecycle is tested.

use crate::collections::clorus_seq;
use crate::once::{Completion, OnceCell};
use crate::value::{clorus_is_exception, clorus_release, Value, ValueTag};

/// A lazy sequence's cell: its thunk runs once, its result normalized to a
/// seq. An exception is not cached: the next force runs the thunk again.
pub(crate) struct LazySeqCell(OnceCell);

impl LazySeqCell {
    pub(crate) unsafe fn new(thunk: *mut Value) -> Self {
        Self(OnceCell::new(thunk))
    }

    pub(crate) fn is_realized(&self) -> bool {
        self.0.is_realized()
    }

    /// The realized seq (owned by the caller), or `Err` when the thunk
    /// forced its own cell.
    pub(crate) unsafe fn force(&self) -> Result<*mut Value, ()> {
        self.0.force(|result| unsafe {
            if clorus_is_exception(result) {
                return Completion::Retry(result);
            }
            // A lazy-seq thunk has the same contract as `seq`: it returns nil
            // or something sequenceable. Normalize it here, once, so
            // `(seq lazy-value)` always yields the canonical sequence.
            let sequenceable = result.is_null()
                || matches!(
                    (*result).tag(),
                    ValueTag::Nil
                        | ValueTag::List
                        | ValueTag::Vector
                        | ValueTag::HashMap
                        | ValueTag::HashSet
                        | ValueTag::LazySeq
                        | ValueTag::SeqNode
                        | ValueTag::VectorSeq
                );
            if !sequenceable {
                clorus_release(result);
                return Completion::Retry(crate::value::runtime_error(
                    "lazy-seq body must return a sequence or nil",
                    Value::nil(),
                ));
            }
            let sequence = clorus_seq(result);
            if !result.is_null() {
                clorus_release(result);
            }
            Completion::Cache(sequence)
        })
    }
}

/// Construct a native lazy-sequence value from a zero-arity thunk. This is an
/// internal runtime primitive; the language-level `lazy-seq` form will own its
/// syntax and arity checks.
#[no_mangle]
pub extern "C" fn clorus_lazy_seq_new(thunk: *mut Value) -> *mut Value {
    unsafe { Value::from_lazy_seq(Box::into_raw(Box::new(LazySeqCell::new(thunk)))) }
}

/// Force one lazy-sequence cell. Recursive realization is an ordinary Clorus
/// exception, never a blocking wait or a poisoned cache entry.
#[no_mangle]
pub extern "C" fn clorus_lazy_seq_force(value: *mut Value) -> *mut Value {
    unsafe {
        if value.is_null() || (*value).tag() != crate::value::ValueTag::LazySeq {
            return Value::nil();
        }
        match (*value).as_lazy_seq().as_ref().expect("lazy sequence cell missing").force() {
            Ok(result) => result,
            Err(()) => {
                crate::value::runtime_error("recursive lazy sequence realization", Value::nil())
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn clorus_is_lazy_seq_i32(value: *mut Value) -> i32 {
    unsafe {
        (!value.is_null() && (*value).tag() == crate::value::ValueTag::LazySeq) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::{clorus_is_lazy_seq_i32, clorus_lazy_seq_force, clorus_lazy_seq_new, LazySeqCell};
    use crate::collections::{clorus_first, clorus_rest, clorus_seq};
    use crate::value::{clorus_is_seq, clorus_release};

    #[test]
    fn nil_result_is_cached_and_released_with_the_cell() {
        unsafe {
            // A null thunk follows the runtime's normal defensive function
            // call behavior and returns nil. This exercises both cache paths
            // without needing LLVM-generated test code.
            let cell = LazySeqCell::new(std::ptr::null_mut());
            let first = cell.force().expect("first force should not recurse");
            let second = cell.force().expect("cached force should not recurse");
            clorus_release(first);
            clorus_release(second);
            drop(cell);
        }
    }

    #[test]
    fn native_wrapper_forces_and_releases_cached_result() {
        unsafe {
            let lazy = clorus_lazy_seq_new(std::ptr::null_mut());
            assert_eq!(clorus_is_lazy_seq_i32(lazy), 1);
            assert!(clorus_is_seq(lazy));
            let first = clorus_lazy_seq_force(lazy);
            let second = clorus_lazy_seq_force(lazy);
            clorus_release(first);
            clorus_release(second);
            clorus_release(lazy);
        }
    }

    #[test]
    fn core_sequence_boundary_accepts_an_empty_native_lazy_sequence() {
        unsafe {
            let lazy = clorus_lazy_seq_new(std::ptr::null_mut());
            let seq = clorus_seq(lazy);
            let first = clorus_first(lazy);
            let rest = clorus_rest(lazy);
            clorus_release(seq);
            clorus_release(first);
            clorus_release(rest);
            clorus_release(lazy);
        }
    }
}
