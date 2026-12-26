//! General sequence steps used to join a realized head to a possibly lazy tail.
//!
//! `PersistentList` intentionally stores a list-node tail for compact finite
//! structural sharing. A `SeqNode` is the separate public-sequence boundary
//! for a head whose tail may be a `LazySeq`, another `SeqNode`, or a list.

use crate::value::{clorus_is_exception, clorus_release, clorus_retain, Value};

/// One immutable sequence step. Both fields are owned references.
pub(crate) struct SeqNode {
    head: *mut Value,
    tail: *mut Value,
}

impl SeqNode {
    unsafe fn new(head: *mut Value, tail: *mut Value) -> Self {
        if !head.is_null() {
            clorus_retain(head);
        }
        if !tail.is_null() {
            clorus_retain(tail);
        }
        Self { head, tail }
    }

    pub(crate) unsafe fn head(&self) -> *mut Value {
        if !self.head.is_null() {
            clorus_retain(self.head);
        }
        self.head
    }

    pub(crate) unsafe fn tail(&self) -> *mut Value {
        if !self.tail.is_null() {
            clorus_retain(self.tail);
        }
        self.tail
    }
}

impl Drop for SeqNode {
    fn drop(&mut self) {
        if !self.head.is_null() {
            unsafe { clorus_release(self.head) };
        }
        if !self.tail.is_null() {
            unsafe { clorus_release(self.tail) };
        }
    }
}

/// Build one sequence step without forcing the tail.
///
/// The tail is normalized through `seq` only when it is an eager collection.
/// A `LazySeq` and another `SeqNode` are preserved unchanged, which is the
/// essential property needed for a genuinely incremental producer.
///
/// # Safety
///
/// `head` and `tail` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_seq_cons(head: *mut Value, tail: *mut Value) -> *mut Value {
    unsafe {
        // Onto nil, a one-item list, as Clojure's `cons`.
        if crate::interfaces::is_nil(tail) {
            return crate::interfaces::list_seq(&[head]);
        }
        // A seq (a lazy one too) is kept as it is, so a lazy tail stays
        // unrealized; anything else seqable becomes its seq, as Clojure's
        // `cons` does.
        let canonical_tail = if crate::interfaces::type_of(tail).iseq().is_some() {
            crate::interfaces::retained(tail)
        } else {
            match crate::interfaces::seq(tail) {
                Ok(seq) => seq,
                Err(exception) => return exception,
            }
        };

        if clorus_is_exception(canonical_tail) {
            return canonical_tail;
        }

        let node = SeqNode::new(head, canonical_tail);
        if !canonical_tail.is_null() {
            clorus_release(canonical_tail);
        }
        Value::from_seq_node(crate::value::small(node))
    }
}

pub(crate) unsafe fn seq_node_head(value: *mut Value) -> *mut Value {
    let node = (*value).as_seq_node();
    (*node).head()
}

pub(crate) unsafe fn seq_node_tail(value: *mut Value) -> *mut Value {
    let node = (*value).as_seq_node();
    (*node).tail()
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{IPersistentCollection, ISeq, Raises, Seqable, ValueType};

/// `(cons item tail)`, as a Result.
pub(crate) unsafe fn cons_result(item: *mut Value, tail: *mut Value) -> Raises<*mut Value> {
    let node = clorus_seq_cons(item, tail);
    if clorus_is_exception(node) { Err(node) } else { Ok(node) }
}

/// A cons cell, Clojure's Cons: a head and a seq (possibly lazy) of the rest.
pub(crate) struct SeqNodeType;
pub(crate) static SEQ_NODE: SeqNodeType = SeqNodeType;

impl crate::interfaces::IObj for SeqNodeType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let node = &*(*this).as_seq_node();
        Ok(Value::from_seq_node(crate::value::small(SeqNode::new(node.head, node.tail))))
    }
}

impl ValueType for SeqNodeType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl Seqable for SeqNodeType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::interfaces::retained(this))
    }
}

impl ISeq for SeqNodeType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(seq_node_head(this))
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let tail = seq_node_tail(this);
        if crate::interfaces::is_nil(tail) {
            clorus_release(tail);
            Ok(crate::list::clorus_list_empty())
        } else {
            Ok(tail)
        }
    }
}

impl IPersistentCollection for SeqNodeType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        cons_result(item, this)
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::list::clorus_list_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::{clorus_seq_cons, seq_node_head, seq_node_tail};
    use crate::lazy_seq::clorus_lazy_seq_new;
    use crate::value::{clorus_release, Value, ValueTag};

    #[test]
    fn sequence_step_owns_head_and_lazy_tail() {
        unsafe {
            let head = Value::long(7);
            let lazy_tail = clorus_lazy_seq_new(std::ptr::null_mut());
            let step = clorus_seq_cons(head, lazy_tail);
            assert_eq!(crate::value::tag_of(step), ValueTag::SeqNode);

            // The step's retained references must remain valid after callers
            // release their original head and tail references.
            clorus_release(head);
            clorus_release(lazy_tail);

            let observed_head = seq_node_head(step);
            assert_eq!(crate::value::long_of(observed_head), 7);
            clorus_release(observed_head);

            let observed_tail = seq_node_tail(step);
            assert_eq!(crate::value::tag_of(observed_tail), ValueTag::LazySeq);
            clorus_release(observed_tail);
            clorus_release(step);
        }
    }
}
