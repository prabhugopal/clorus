/// Persistent Vector implementation
///
/// A 32-way branching tree (trie) with tail optimization.
/// Based on Clojure's PersistentVector and Phil Bagwell's "Ideal Hash Trees".
///
/// Structure:
/// - 32-way branching (5 bits per level)
/// - Tail optimization (last 32 elements)
/// - Path copying for updates
/// - Structural sharing between versions
///
/// Performance:
/// - conj: O(1) amortized
/// - nth: O(log32 n) ≈ O(1) - max 7 levels for 2^32 elements
/// - assoc: O(log32 n)
/// - count: O(1)

use crate::value::{Value, ValueTag};
use std::sync::atomic::{AtomicU64, Ordering};
use std::ptr::null_mut;

/// Branching factor (32 = 2^5)
const BRANCHING_FACTOR: usize = 32;
const SHIFT_INCREMENT: u8 = 5;


/// Vector node - internal node in the trie
///
/// Each node has 32 slots. Can contain either:
/// - Pointers to child nodes (internal levels)
/// - Pointers to Values (leaf level)
#[repr(C)]
struct VectorNode {
    refcount: AtomicU64,
    /// Array of 32 pointers (to nodes or values)
    children: [*mut u8; BRANCHING_FACTOR],
}

impl VectorNode {
    /// Create a new empty node
    fn new() -> *mut Self {
        let node = Box::new(VectorNode {
            refcount: AtomicU64::new(1),
            children: [null_mut(); BRANCHING_FACTOR],
        });
        Box::into_raw(node)
    }

    /// Clone a node (shallow copy)
    unsafe fn clone_node(node: *const Self) -> *mut Self {
        if node.is_null() {
            return null_mut();
        }

        let new_node = Self::new();

        // Copy children pointers
        for i in 0..BRANCHING_FACTOR {
            (*new_node).children[i] = (*node).children[i];
        }

        new_node
    }
}

/// Tail array - optimization for the last 32 elements
type TailArray = [*mut Value; BRANCHING_FACTOR];

/// Persistent Vector
///
/// Immutable vector with efficient updates through structural sharing.
#[repr(C)]
pub struct PersistentVector {
    /// Reference count for this vector
    refcount: AtomicU64,
    /// Total number of elements
    count: u64,
    /// Tree depth (shift = depth * 5)
    /// shift=5 means 1 level (32 elements)
    /// shift=10 means 2 levels (1024 elements)
    /// etc.
    shift: u8,
    /// Root of the tree (null if count <= 32)
    root: *mut VectorNode,
    /// Last 32 elements (optimization)
    tail: *mut TailArray,
    /// Number of elements in tail (0-32)
    tail_len: u8,
    /// The type of its elements, for a vector `vector-of` made: each
    /// element added is cast to it (as `(long x)` casts). None for any.
    prim: Option<crate::array::Kind>,
}

impl PersistentVector {
    /// An empty vector of elements of type `prim` (None for any).
    pub fn empty_of(prim: Option<crate::array::Kind>) -> *mut Self {
        let vec = Self::empty();
        unsafe { (*vec).prim = prim };
        vec
    }

    /// The type of its elements, for a vector `vector-of` made.
    pub fn prim(&self) -> Option<crate::array::Kind> {
        self.prim
    }

    /// Create an empty vector
    pub fn empty() -> *mut Self {
        let vec = Box::new(PersistentVector {
            refcount: AtomicU64::new(1),
            count: 0,
            shift: SHIFT_INCREMENT,
            root: null_mut(),
            tail: null_mut(),
            tail_len: 0,
            prim: None,
        });
        let ptr = Box::into_raw(vec);
        ptr
    }

    /// Get element count
    #[inline]
    pub unsafe fn count(&self) -> u64 {
        self.count
    }

    /// Check if vector is empty
    #[inline]
    pub unsafe fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Append element to end of vector (conj)
    ///
    /// Fast path: If tail has room, just add to tail
    /// Slow path: Push tail to tree, create new tail
    pub unsafe fn conj(vec: *const Self, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        // Retain the value
        if !value.is_null() {
            (*value).header().retain();
        }

        // Fast path: room in tail
        if vec_ref.tail_len < BRANCHING_FACTOR as u8 {
            return Self::append_to_tail(vec, value);
        }

        // Slow path: push tail to tree
        Self::push_tail_to_tree(vec, value)
    }

    /// Fast path: append to tail
    unsafe fn append_to_tail(vec: *const Self, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        // Create new vector (copy metadata)
        let new_vec = Box::new(PersistentVector {
            refcount: AtomicU64::new(1),
            count: vec_ref.count + 1,
            shift: vec_ref.shift,
            root: vec_ref.root,
            tail: null_mut(),
            tail_len: vec_ref.tail_len + 1,
            prim: vec_ref.prim,
        });
        let new_vec_ptr = Box::into_raw(new_vec);

        // Retain root
        if !vec_ref.root.is_null() {
            (*vec_ref.root).refcount.fetch_add(1, Ordering::Relaxed);
        }

        // Clone tail array
        let new_tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
        (*new_vec_ptr).tail = new_tail;

        // Copy existing tail elements
        if !vec_ref.tail.is_null() {
            for i in 0..vec_ref.tail_len as usize {
                let elem = (*vec_ref.tail)[i];
                (*new_tail)[i] = elem;
                if !elem.is_null() {
                    (*elem).header().retain();
                }
            }
        }

        // Add new element
        (*new_tail)[vec_ref.tail_len as usize] = value;

        new_vec_ptr
    }

    /// Slow path: push tail to tree, start new tail
    unsafe fn push_tail_to_tree(vec: *const Self, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        // Calculate elements currently in tree (not in tail)
        let tree_count = vec_ref.count - vec_ref.tail_len as u64;

        let new_root = if tree_count == 0 {
            // No tree yet - tail becomes first node
            Self::tail_to_node(vec_ref.tail) as *mut VectorNode
        } else {
            // Will overflow current tree level?
            // Capacity at current shift is 2^shift elements
            let capacity = 1u64 << vec_ref.shift;
            let overflow = tree_count >= capacity;

            if overflow {
                // Need new root level. Child 1 must be a subtree at the previous
                // shift depth, not a raw leaf node, otherwise nth will descend one
                // level too far once the vector grows past 32^2 elements.
                let new_root = VectorNode::new();
                (*new_root).children[0] = vec_ref.root as *mut u8;
                if !vec_ref.root.is_null() {
                    (*vec_ref.root).refcount.fetch_add(1, Ordering::Relaxed);
                }
                (*new_root).children[1] =
                    Self::push_tail(null_mut(), vec_ref.shift, tree_count, vec_ref.tail) as *mut u8;
                new_root
            } else {
                // Add tail to existing tree
                Self::push_tail(vec_ref.root, vec_ref.shift, tree_count, vec_ref.tail)
            }
        };

        let new_shift = if tree_count == 0 {
            SHIFT_INCREMENT
        } else if tree_count >= (1u64 << vec_ref.shift) {
            vec_ref.shift + SHIFT_INCREMENT
        } else {
            vec_ref.shift
        };

        // Create new vector with new tail containing just the new element
        let new_tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
        (*new_tail)[0] = value;

        let new_vec = Box::new(PersistentVector {
            refcount: AtomicU64::new(1),
            count: vec_ref.count + 1,
            shift: new_shift,
            root: new_root,
            tail: new_tail,
            tail_len: 1,
            prim: vec_ref.prim,
        });

        let new_vec_ptr = Box::into_raw(new_vec);
        new_vec_ptr
    }

    /// Convert tail array to tree node
    unsafe fn tail_to_node(tail: *const TailArray) -> *mut u8 {
        if tail.is_null() {
            return null_mut();
        }

        let node = VectorNode::new();
        for i in 0..BRANCHING_FACTOR {
            (*node).children[i] = (*tail)[i] as *mut u8;
            let val = (*tail)[i];
            if !val.is_null() {
                (*val).header().retain();
            }
        }
        node as *mut u8
    }

    /// Push tail into tree at the correct position
    unsafe fn push_tail(
        node: *mut VectorNode,
        level: u8,
        count: u64,
        tail: *const TailArray,
    ) -> *mut VectorNode {
        if level == SHIFT_INCREMENT {
            // At leaf level - just return tail as a leaf node
            // Don't wrap it in another node!
            Self::tail_to_node(tail) as *mut VectorNode
        } else {
            // Internal level - calculate which child to descend into
            let shift_amt = level - SHIFT_INCREMENT;
            let subidx = ((count >> shift_amt) & 0x1F) as usize;

            // Clone this node and recurse
            let new_node = VectorNode::clone_node(node);
            if new_node.is_null() {
                // Original node was null - create new path
                let new_node = VectorNode::new();
                let new_child = Self::push_tail(null_mut(), level - SHIFT_INCREMENT, count, tail);
                (*new_node).children[subidx] = new_child as *mut u8;
                new_node
            } else {
                // Retain shared children (excluding the branch we overwrite)
                for i in 0..BRANCHING_FACTOR {
                    if i == subidx {
                        continue;
                    }
                    let child = (*new_node).children[i] as *mut VectorNode;
                    if !child.is_null() {
                        (*child).refcount.fetch_add(1, Ordering::Relaxed);
                    }
                }
                // Clone existing node and recurse into child
                let child = (*node).children[subidx] as *mut VectorNode;
                let new_child = Self::push_tail(child, level - SHIFT_INCREMENT, count, tail);
                (*new_node).children[subidx] = new_child as *mut u8;
                new_node
            }
        }
    }

    /// Get element at index (nth)
    pub unsafe fn nth(vec: *const Self, index: u64) -> *mut Value {
        let vec_ref = &*vec;

        if index >= vec_ref.count {
            return Value::nil();
        }

        // Check if index is in tail
        let tail_start = vec_ref.count - vec_ref.tail_len as u64;
        if index >= tail_start {
            let tail_index = (index - tail_start) as usize;
            let val = (*vec_ref.tail)[tail_index];
            if !val.is_null() {
                (*val).header().retain();
            }
            return val;
        }

        // Navigate tree
        let mut node = vec_ref.root;
        let mut level = vec_ref.shift;

        while level > SHIFT_INCREMENT {
            // Extract bits for this level
            let shift_amt = level - SHIFT_INCREMENT;
            let child_index = ((index >> shift_amt) & 0x1F) as usize;
            node = (*node).children[child_index] as *mut VectorNode;
            level -= SHIFT_INCREMENT;
        }

        // At leaf level - extract final bits
        let leaf_index = (index & 0x1F) as usize;
        let val = (*node).children[leaf_index] as *mut Value;
        if !val.is_null() {
            (*val).header().retain();
        }
        val
    }

    /// Update element at index (assoc)
    pub unsafe fn assoc(vec: *const Self, index: u64, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        if index >= vec_ref.count {
            // Out of bounds - caller decides fallback (typically nil at Value boundary).
            return null_mut();
        }

        // Retain new value
        if !value.is_null() {
            (*value).header().retain();
        }

        // Check if index is in tail
        let tail_start = vec_ref.count - vec_ref.tail_len as u64;
        if index >= tail_start {
            return Self::assoc_tail(vec, index - tail_start, value);
        }

        // Update in tree - requires path copying
        Self::assoc_tree(vec, index, value)
    }

    /// Update element in tail
    unsafe fn assoc_tail(vec: *const Self, tail_index: u64, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        // Create new vector
        let new_vec = Box::new(PersistentVector {
            refcount: AtomicU64::new(1),
            count: vec_ref.count,
            shift: vec_ref.shift,
            root: vec_ref.root,
            tail: null_mut(),
            tail_len: vec_ref.tail_len,
            prim: vec_ref.prim,
        });
        let new_vec_ptr = Box::into_raw(new_vec);

        // Retain root
        if !vec_ref.root.is_null() {
            (*vec_ref.root).refcount.fetch_add(1, Ordering::Relaxed);
        }

        // Clone tail with updated value
        let new_tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
        (*new_vec_ptr).tail = new_tail;

        for i in 0..vec_ref.tail_len as usize {
            if i == tail_index as usize {
                (*new_tail)[i] = value;
            } else {
                let elem = (*vec_ref.tail)[i];
                (*new_tail)[i] = elem;
                if !elem.is_null() {
                    (*elem).header().retain();
                }
            }
        }

        new_vec_ptr
    }

    /// Update element in tree (path copying)
    unsafe fn assoc_tree(vec: *const Self, index: u64, value: *mut Value) -> *mut Self {
        let vec_ref = &*vec;

        // Clone path and update
        let new_root = Self::do_assoc(vec_ref.root, vec_ref.shift, index, value);

        // Create new vector with a cloned tail to avoid sharing the tail array
        let new_vec = Box::new(PersistentVector {
            refcount: AtomicU64::new(1),
            count: vec_ref.count,
            shift: vec_ref.shift,
            root: new_root,
            tail: null_mut(),
            tail_len: vec_ref.tail_len,
            prim: vec_ref.prim,
        });
        let new_vec_ptr = Box::into_raw(new_vec);

        // Clone tail elements
        if !vec_ref.tail.is_null() {
            let new_tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
            (*new_vec_ptr).tail = new_tail;
            for i in 0..vec_ref.tail_len as usize {
                let elem = (*vec_ref.tail)[i];
                (*new_tail)[i] = elem;
                if !elem.is_null() {
                    (*elem).header().retain();
                }
            }
        }

        new_vec_ptr
    }

    /// The vector without its last element, as Clojure's pop: O(log n),
    /// sharing everything but the path to the last leaf. None when empty.
    pub unsafe fn pop(vec: *const Self) -> Option<*mut Self> {
        let vec_ref = &*vec;
        match vec_ref.count {
            0 => return None,
            1 => return Some(Self::empty_of(vec_ref.prim)),
            _ => {}
        }
        let retain_values = |values: &[*mut Value]| {
            for &v in values {
                if !v.is_null() {
                    (*v).header().retain();
                }
            }
        };
        let new_vec = |count, shift, root, tail, tail_len| {
            Box::into_raw(Box::new(PersistentVector {
                refcount: AtomicU64::new(1),
                count,
                shift,
                root,
                tail,
                tail_len,
                prim: vec_ref.prim,
            }))
        };

        if vec_ref.tail_len > 1 {
            // The last element is in the tail: a shorter copy of it.
            let tail_len = vec_ref.tail_len - 1;
            let tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
            let kept = &(&(*vec_ref.tail))[..tail_len as usize];
            (&mut (*tail))[..tail_len as usize].copy_from_slice(kept);
            retain_values(kept);
            if !vec_ref.root.is_null() {
                (*vec_ref.root).refcount.fetch_add(1, Ordering::Relaxed);
            }
            return Some(new_vec(vec_ref.count - 1, vec_ref.shift, vec_ref.root, tail, tail_len));
        }

        // The tail holds only the last element: the tree's last leaf, which
        // is full, becomes the tail, and the tree loses that leaf.
        let tree_count = vec_ref.count - 1;
        let last = tree_count - 1;
        let mut leaf = vec_ref.root;
        let mut level = vec_ref.shift;
        while level > SHIFT_INCREMENT {
            leaf = (*leaf).children[((last >> (level - SHIFT_INCREMENT)) & 0x1F) as usize] as *mut VectorNode;
            level -= SHIFT_INCREMENT;
        }
        let tail = Box::into_raw(Box::new([null_mut(); BRANCHING_FACTOR]));
        for i in 0..BRANCHING_FACTOR {
            (*tail)[i] = (*leaf).children[i] as *mut Value;
        }
        retain_values(&(&(*tail))[..]);

        let mut root = Self::pop_tail(vec_ref.root, vec_ref.shift, last);
        let mut shift = vec_ref.shift;
        if root.is_null() {
            shift = SHIFT_INCREMENT;
        } else if shift > SHIFT_INCREMENT && (*root).children[1].is_null() {
            // One child left: it is the root, a level lower. The new root
            // node holds the only reference this vector has to it.
            let only = (*root).children[0] as *mut VectorNode;
            drop(Box::from_raw(root));
            root = only;
            shift -= SHIFT_INCREMENT;
        }
        Some(new_vec(vec_ref.count - 1, shift, root, tail, BRANCHING_FACTOR as u8))
    }

    /// `node` (at `level`) without the leaf holding element `last`, its
    /// last: a new node sharing the other children, or null when nothing
    /// is left.
    unsafe fn pop_tail(node: *mut VectorNode, level: u8, last: u64) -> *mut VectorNode {
        if level == SHIFT_INCREMENT {
            return null_mut();
        }
        let subidx = ((last >> (level - SHIFT_INCREMENT)) & 0x1F) as usize;
        let child = (*node).children[subidx] as *mut VectorNode;
        let new_child = Self::pop_tail(child, level - SHIFT_INCREMENT, last);
        if new_child.is_null() && subidx == 0 {
            return null_mut();
        }
        let new_node = VectorNode::clone_node(node);
        for i in 0..BRANCHING_FACTOR {
            let shared = (*new_node).children[i] as *mut VectorNode;
            if i != subidx && !shared.is_null() {
                (*shared).refcount.fetch_add(1, Ordering::Relaxed);
            }
        }
        (*new_node).children[subidx] = new_child as *mut u8;
        new_node
    }

    /// Recursive path copying for assoc
    unsafe fn do_assoc(
        node: *mut VectorNode,
        level: u8,
        index: u64,
        value: *mut Value,
    ) -> *mut VectorNode {
        // Clone this node
        let new_node = VectorNode::clone_node(node);

        // Extract the appropriate bits for this level
        let shift_amt = if level > SHIFT_INCREMENT { level - SHIFT_INCREMENT } else { 0 };
        let child_index = ((index >> shift_amt) & 0x1F) as usize;

        if level == SHIFT_INCREMENT {
            // Leaf level - update value
            (*new_node).children[child_index] = value as *mut u8;
            // Retain other values since we're sharing them from the old node
            for i in 0..BRANCHING_FACTOR {
                if i == child_index {
                    continue;
                }
                let child_val = (*new_node).children[i] as *mut Value;
                if !child_val.is_null() {
                    (*child_val).header().retain();
                }
            }
        } else {
            // Internal level - recurse
            let child = (*node).children[child_index] as *mut VectorNode;
            let new_child = Self::do_assoc(child, level - SHIFT_INCREMENT, index, value);
            (*new_node).children[child_index] = new_child as *mut u8;

            // Retain other children
            for i in 0..BRANCHING_FACTOR {
                if i != child_index && !(*new_node).children[i].is_null() {
                    // These are shared - increment refcount
                    let child_node = (*new_node).children[i] as *mut VectorNode;
                    (*child_node).refcount.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        new_node
    }
}

// Cleanup functions

unsafe fn release_node(node: *mut VectorNode, level: u8) {
    if node.is_null() {
        return;
    }

    if crate::value::last_reference(&(*node).refcount) {
        // Last reference - recursively release children
        if level == SHIFT_INCREMENT {
            // Leaf level - children are Values
            for i in 0..BRANCHING_FACTOR {
                let child = (*node).children[i] as *mut Value;
                if !child.is_null() {
                    crate::value::clorus_release(child);
                }
            }
        } else {
            // Internal level - children are nodes
            for i in 0..BRANCHING_FACTOR {
                let child = (*node).children[i] as *mut VectorNode;
                release_node(child, level - SHIFT_INCREMENT);
            }
        }

        // Free the node
        drop(Box::from_raw(node));
    }
}

pub(crate) unsafe fn release_vector(vec: *mut PersistentVector) {
    if vec.is_null() {
        return;
    }

    if crate::value::last_reference(&(*vec).refcount) {
        // Release root
        if !(*vec).root.is_null() {
            release_node((*vec).root, (*vec).shift);
        }

        // Release tail
        if !(*vec).tail.is_null() {
            for i in 0..(*vec).tail_len as usize {
                let elem = (*(*vec).tail)[i];
                if !elem.is_null() {
                    crate::value::clorus_release(elem);
                }
            }
            drop(Box::from_raw((*vec).tail));
        }

        // Free the vector
        drop(Box::from_raw(vec));
    }
}

// FFI functions for LLVM

#[no_mangle]
pub extern "C" fn clorus_vector_empty() -> *mut Value {
    let vec = PersistentVector::empty();
    Value::from_ptr(ValueTag::Vector, vec as *mut u8)
}

#[no_mangle]
pub extern "C" fn clorus_vector_conj(vec_val: *mut Value, elem: *mut Value) -> *mut Value {
    if vec_val.is_null() {
        return clorus_vector_empty();
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        let Some(prim) = (*vec_ptr).prim else {
            return Value::from_ptr(ValueTag::Vector, PersistentVector::conj(vec_ptr, elem) as *mut u8);
        };
        match cast(prim, elem) {
            Ok(elem) => {
                let new_vec = PersistentVector::conj(vec_ptr, elem);
                crate::value::clorus_release(elem);
                Value::from_ptr(ValueTag::Vector, new_vec as *mut u8)
            }
            Err(error) => error,
        }
    }
}

/// `x` as a vector of `prim` holds it: cast as `vector-of`'s element type
/// casts (`(long x)`, `(char x)`, ...); a boolean element is `x`'s truth.
/// Borrows `x`; the element (or the error) is owned.
unsafe fn cast(prim: crate::array::Kind, x: *mut Value) -> Result<*mut Value, *mut Value> {
    use crate::array::Kind;
    use crate::arithmetic as a;
    let cast: extern "C" fn(*mut Value) -> *mut Value = match prim {
        Kind::Long => a::clorus_to_long,
        Kind::Int => a::clorus_to_int,
        Kind::Short => a::clorus_to_short,
        Kind::Byte => a::clorus_to_byte,
        Kind::Char => a::clorus_to_char,
        Kind::Double => a::clorus_to_double,
        Kind::Float => a::clorus_to_float,
        Kind::Boolean => return Ok(Value::boolean(crate::value::clorus_is_truthy(x) != 0)),
        Kind::Object => {
            crate::value::clorus_retain(x);
            return Ok(x);
        }
    };
    let elem = cast(x);
    if crate::error::is_exception(elem) {
        Err(elem)
    } else {
        Ok(elem)
    }
}

/// `(vector-of t)`: an empty vector whose elements are of type `t`, a
/// keyword (`:long`, `:int`, `:short`, `:byte`, `:char`, `:double`,
/// `:float`, `:boolean`). Borrows `t`.
#[no_mangle]
pub extern "C" fn clorus_typed_vector(t: *mut Value) -> *mut Value {
    unsafe {
        let kind = (!t.is_null() && (*t).tag() == ValueTag::Keyword)
            .then(|| crate::array::Kind::named((*t).as_keyword()))
            .filter(|k| *k != crate::array::Kind::Object);
        match kind {
            Some(kind) => Value::from_ptr(ValueTag::Vector, PersistentVector::empty_of(Some(kind)) as *mut u8),
            None => crate::error::raise(
                crate::error::Kind::IllegalArgument,
                &format!("Unrecognized type {}", crate::printer::print(t, crate::string::PrintMode::Readable).unwrap_or_default()),
            ),
        }
    }
}

/// Whether `v` is a vector `vector-of` made.
pub(crate) unsafe fn is_typed(v: *mut Value) -> bool {
    !v.is_null() && (*v).tag() == ValueTag::Vector && (*vector_of(v)).prim.is_some()
}

#[no_mangle]
pub extern "C" fn clorus_vector_nth(vec_val: *mut Value, index: u64) -> *mut Value {
    if vec_val.is_null() {
        return Value::nil();
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        PersistentVector::nth(vec_ptr, index)
    }
}

#[no_mangle]
pub extern "C" fn clorus_vector_assoc(
    vec_val: *mut Value,
    index: u64,
    elem: *mut Value,
) -> *mut Value {
    if vec_val.is_null() {
        return Value::nil();
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        let elem = match (*vec_ptr).prim {
            Some(prim) => match cast(prim, elem) {
                Ok(elem) => elem,
                Err(error) => return error,
            },
            None => {
                crate::value::clorus_retain(elem);
                elem
            }
        };
        let new_vec = PersistentVector::assoc(vec_ptr, index, elem);
        crate::value::clorus_release(elem);
        if new_vec.is_null() {
            return Value::nil();
        }
        Value::from_ptr(ValueTag::Vector, new_vec as *mut u8)
    }
}

/// `(pop v)` of a vector: it without its last element, or the error
/// Clojure raises when it is empty. Borrows `vec_val`.
#[no_mangle]
pub extern "C" fn clorus_vector_pop(vec_val: *mut Value) -> *mut Value {
    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        match PersistentVector::pop(vec_ptr) {
            Some(popped) => crate::value::keeping_meta(vec_val, Value::from_ptr(ValueTag::Vector, popped as *mut u8)),
            None => crate::error::raise(crate::error::Kind::IllegalState, "Can't pop empty vector"),
        }
    }
}

#[no_mangle]
pub extern "C" fn clorus_vector_count(vec_val: *mut Value) -> u64 {
    if vec_val.is_null() {
        return 0;
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        (*vec_ptr).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_vector() {
        let vec = PersistentVector::empty();
        unsafe {
            assert_eq!((*vec).count(), 0);
            assert!((*vec).is_empty());
            release_vector(vec);
        }
    }

    #[test]
    fn test_conj_small() {
        let vec = PersistentVector::empty();

        unsafe {
            let val1 = Value::double(1.0);
            let vec1 = PersistentVector::conj(vec, val1);
            assert_eq!((*vec1).count(), 1);

            let val2 = Value::double(2.0);
            let vec2 = PersistentVector::conj(vec1, val2);
            assert_eq!((*vec2).count(), 2);

            // Original vector still empty
            assert_eq!((*vec).count(), 0);

            release_vector(vec);
            release_vector(vec1);
            release_vector(vec2);
        }
    }

    #[test]
    fn test_nth() {
        let vec = PersistentVector::empty();

        unsafe {
            let mut current = vec;
            for i in 0..10 {
                let val = Value::double(i as f64);
                current = PersistentVector::conj(current, val);
            }

            // Check all elements
            for i in 0..10 {
                let val = PersistentVector::nth(current, i);
                assert_eq!((*val).as_double(), i as f64);
                crate::value::clorus_release(val);
            }

            release_vector(current);
        }
    }

    #[test]
    fn test_conj_large() {
        // Test with more than 32 elements (forces tree creation)
        let vec = PersistentVector::empty();

        unsafe {
            let mut current = vec;
            for i in 0..100 {
                let val = Value::double(i as f64);
                current = PersistentVector::conj(current, val);
            }

            assert_eq!((*current).count(), 100);

            // Verify all elements
            for i in 0..100 {
                let val = PersistentVector::nth(current, i);
                assert_eq!((*val).as_double(), i as f64);
                crate::value::clorus_release(val);
            }

            release_vector(current);
        }
    }

    #[test]
    fn test_assoc() {
        let vec = PersistentVector::empty();

        unsafe {
            let mut current = vec;
            for i in 0..10 {
                let val = Value::double(i as f64);
                current = PersistentVector::conj(current, val);
            }

            // Update element at index 5
            let new_val = Value::double(99.0);
            let vec2 = PersistentVector::assoc(current, 5, new_val);

            // Original unchanged
            let val = PersistentVector::nth(current, 5);
            assert_eq!((*val).as_double(), 5.0);
            crate::value::clorus_release(val);

            // New vector has updated value
            let val = PersistentVector::nth(vec2, 5);
            assert_eq!((*val).as_double(), 99.0);
            crate::value::clorus_release(val);

            release_vector(current);
            release_vector(vec2);
        }
    }

    #[test]
    fn test_assoc_out_of_bounds_returns_null_ptr() {
        let vec = PersistentVector::empty();

        unsafe {
            let mut current = vec;
            for i in 0..4 {
                let val = Value::double(i as f64);
                current = PersistentVector::conj(current, val);
            }

            let new_val = Value::double(99.0);
            let vec2 = PersistentVector::assoc(current, 99, new_val);
            assert!(vec2.is_null());

            // assoc retains only on in-bounds path; release our test value.
            crate::value::clorus_release(new_val);
            release_vector(current);
        }
    }

    #[test]
    fn pops_every_size_back_to_empty() {
        unsafe {
            for n in [1u64, 2, 31, 32, 33, 64, 65, 1024, 1056, 1057, 33 * 1024 + 40] {
                let mut vec = PersistentVector::empty();
                for i in 0..n {
                    let v = Value::long(i as i64);
                    let next = PersistentVector::conj(vec, v);
                    crate::value::clorus_release(v);
                    release_vector(vec);
                    vec = next;
                }
                for size in (0..n).rev() {
                    let popped = PersistentVector::pop(vec).expect("non-empty");
                    assert_eq!((*popped).count(), size);
                    for i in [0, size / 2, size.saturating_sub(1)] {
                        if i < size {
                            let v = PersistentVector::nth(popped, i);
                            assert_eq!((*v).as_long(), i as i64, "n={n} size={size} i={i}");
                            crate::value::clorus_release(v);
                        }
                    }
                    // The original is unchanged.
                    let last = PersistentVector::nth(vec, size);
                    assert_eq!((*last).as_long(), size as i64);
                    crate::value::clorus_release(last);
                    release_vector(vec);
                    vec = popped;
                }
                assert!(PersistentVector::pop(vec).is_none());
                release_vector(vec);
            }
        }
    }

    #[test]
    fn test_structural_sharing() {
        let vec1 = PersistentVector::empty();

        unsafe {
            let mut current = vec1;
            // Fill exactly 64 elements - this fills tree and tail completely
            for i in 0..64 {
                let val = Value::double(i as f64);
                current = PersistentVector::conj(current, val);
            }
            // At this point: tree=[0..31], tail=[32..63] (full)

            // Add 65th element - this pushes tail to tree, creating new root
            let val = Value::double(64.0);
            let vec2 = PersistentVector::conj(current, val);
            // Now vec2: tree=[0..63], tail=[64]

            // Both vectors should share most nodes
            // Verify by checking root is different (path copying)
            assert_ne!((*current).root, (*vec2).root);

            release_vector(current);
            release_vector(vec2);
        }
    }
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{
    index_of, Associative, ContainsKey, Counted, ILookup, IPersistentCollection, Indexed, Raises, Seqable, ValueType,
};

/// A vector, Clojure's PersistentVector.
pub(crate) struct VectorType;
pub(crate) static VECTOR: VectorType = VectorType;

impl crate::interfaces::IObj for VectorType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let vector = (*this).as_ptr() as *mut PersistentVector;
        (*vector).refcount.fetch_add(1, Ordering::Relaxed);
        Ok(Value::from_ptr(ValueTag::Vector, vector as *mut u8))
    }
}

unsafe fn vector_of(this: *mut Value) -> *mut PersistentVector {
    (*this).as_ptr() as *mut PersistentVector
}

/// The item at `index`, if the vector has one there.
unsafe fn item_at(this: *mut Value, index: i64) -> Option<*mut Value> {
    let vec = vector_of(this);
    (0..(*vec).count() as i64).contains(&index).then(|| PersistentVector::nth(vec, index as u64))
}

impl ValueType for VectorType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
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
    fn associative(&self) -> Option<&dyn Associative> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl Seqable for VectorType {
    /// A cursor into the vector: no copy.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(if (*vector_of(this)).is_empty() { Value::nil() } else { Value::from_vector_seq(this, 0) })
    }
}

impl Counted for VectorType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok((*vector_of(this)).count() as i64)
    }
}

impl Indexed for VectorType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        Ok(item_at(this, index))
    }
}

impl ILookup for VectorType {
    /// An integer key is an index; any other key is absent.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(index_of(key).and_then(|i| item_at(this, i)))
    }
}

impl ContainsKey for VectorType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        Ok(index_of(key).is_some_and(|i| (0..(*vector_of(this)).count() as i64).contains(&i)))
    }
}

impl Associative for VectorType {
    /// The item at index `key` replaced, or added when `key` is the count.
    unsafe fn assoc(&self, this: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
        let Some(index) = index_of(key) else {
            return Err(crate::error::raise(crate::error::Kind::IllegalArgument, "Key must be integer"));
        };
        let count = (*vector_of(this)).count() as i64;
        if index == count {
            Ok(clorus_vector_conj(this, val))
        } else if (0..count).contains(&index) {
            Ok(clorus_vector_assoc(this, index as u64, val))
        } else {
            Err(crate::error::index(index, count))
        }
    }
}

impl IPersistentCollection for VectorType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        Ok(clorus_vector_conj(this, item))
    }
    /// An empty vector of the same element type.
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(Value::from_ptr(ValueTag::Vector, PersistentVector::empty_of((*vector_of(this)).prim) as *mut u8))
    }
}
