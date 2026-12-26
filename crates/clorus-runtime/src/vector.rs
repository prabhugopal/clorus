//! Clojure's PersistentVector: a 32-way trie of the elements before the
//! last up-to-32, which are kept in a tail (Bagwell's "Ideal Hash Trees",
//! as Clojure builds it).
//!
//! - `conj`: O(1) amortized, and no copying (see `Tail`).
//! - `nth`, `assoc`: O(log32 n), at most 7 levels for 2^32 elements.
//! - `count`: O(1).
//!
//! Updates copy the path they change and share everything else. A vector
//! only its owner can see (a transient's) is changed in place instead: see
//! `conj_mut`.

use crate::value::{Value, ValueTag};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Branching factor (32 = 2^5)
const BRANCHING_FACTOR: usize = 32;
const SHIFT_INCREMENT: u8 = 5;

/// A node of the trie: 32 children, which are nodes, or at the last level
/// the elements.
#[repr(C)]
struct VectorNode {
    refcount: AtomicU64,
    children: [*mut u8; BRANCHING_FACTOR],
}

impl VectorNode {
    fn new() -> *mut Self {
        Box::into_raw(Box::new(VectorNode { refcount: AtomicU64::new(1), children: [null_mut(); BRANCHING_FACTOR] }))
    }

    /// A new node with `node`'s children (not retained).
    unsafe fn clone_node(node: *const Self) -> *mut Self {
        if node.is_null() {
            return null_mut();
        }
        let new_node = Self::new();
        unsafe { (*new_node).children = (*node).children };
        new_node
    }
}

/// The last up-to-32 elements of a vector, shared by the vectors conj'ed
/// one from another. The first `claimed` slots are filled and never change
/// again; a vector sees the first `tail_len` of them. Conj onto a vector
/// whose `tail_len` is `claimed` takes the next slot, with one
/// compare-and-swap, and shares the buffer; conj onto an older vector,
/// whose next slot another vector has taken, copies its part. So a run of
/// conj copies nothing, while every vector stays immutable and safe to
/// share between threads: a slot is written once, by the thread that
/// claimed it, before the vector that sees it exists.
///
/// A buffer has room for `capacity` items, at most 32: a small vector's
/// fits it, as Clojure's array does, and doubles as conj fills it; a
/// buffer only its vector holds grows in place.
#[repr(C)]
struct Tail {
    refcount: AtomicU64,
    claimed: AtomicUsize,
    capacity: usize,
    items: [*mut Value; 0],
}

impl Tail {
    fn layout(capacity: usize) -> std::alloc::Layout {
        let items = std::alloc::Layout::array::<*mut Value>(capacity).expect("a tail's size fits");
        std::alloc::Layout::new::<Tail>().extend(items).expect("a tail's size fits").0.pad_to_align()
    }

    /// The room a buffer gets to hold `len` items and be appended to:
    /// the next power of two, at least 2, at most 32.
    fn room_for(len: usize) -> usize {
        len.next_power_of_two().clamp(2, BRANCHING_FACTOR)
    }

    unsafe fn slots(tail: *mut Self) -> *mut *mut Value {
        (unsafe { std::ptr::addr_of_mut!((*tail).items) }) as *mut *mut Value
    }

    /// A buffer with room for `capacity` items holding `items`, whose
    /// references it takes.
    unsafe fn with_capacity(items: &[*mut Value], capacity: usize) -> *mut Self {
        debug_assert!(items.len() <= capacity && capacity <= BRANCHING_FACTOR);
        let layout = Self::layout(capacity);
        let tail = unsafe { std::alloc::alloc(layout) } as *mut Self;
        if tail.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        unsafe { tail.write(Tail {
            refcount: AtomicU64::new(1),
            claimed: AtomicUsize::new(items.len()),
            capacity,
            items: [],
        }) };
        unsafe { std::ptr::copy_nonoverlapping(items.as_ptr(), Self::slots(tail), items.len()) };
        tail
    }

    /// A buffer holding exactly `items`, whose references it takes.
    unsafe fn new(items: &[*mut Value]) -> *mut Self {
        unsafe { Self::with_capacity(items, items.len().max(1)) }
    }

    /// A buffer of its own, with room for `capacity` items, holding the
    /// first `len` items of `tail`.
    unsafe fn copy(tail: *mut Self, len: usize, capacity: usize) -> *mut Self {
        let items = unsafe { Self::items(tail, len) };
        for &item in items {
            unsafe { crate::value::clorus_retain(item) };
        }
        unsafe { Self::with_capacity(items, capacity) }
    }

    /// The first `len` items of `tail` (all filled), borrowed.
    unsafe fn items<'a>(tail: *mut Self, len: usize) -> &'a [*mut Value] {
        if tail.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(Self::slots(tail), len) }
        }
    }

    /// Put `value` (its reference taken) in slot `len` of `tail`, if it
    /// has room and no vector has taken that slot. Whether it did.
    unsafe fn try_append(tail: *mut Self, len: usize, value: *mut Value) -> bool {
        if len >= unsafe { (*tail).capacity }
            || unsafe { (*tail).claimed.compare_exchange(len, len + 1, Ordering::AcqRel, Ordering::Relaxed) }.is_err()
        {
            return false;
        }
        unsafe { Self::slots(tail).add(len).write(value) };
        true
    }

    /// `extended` for a vector nothing else refers to (a transient's, or one
    /// at a local's last read): when no other vector shares its buffer
    /// either, no other thread can reach the buffer, so the slot is taken
    /// without the atomic exchange that sharing needs.
    unsafe fn extended_unique(tail: *mut Self, len: usize, value: *mut Value) -> *mut Self {
        if !tail.is_null()
            && len < unsafe { (*tail).capacity }
            && unsafe { (*tail).refcount.load(Ordering::Acquire) } == 1
            && unsafe { (*tail).claimed.load(Ordering::Relaxed) } == len
        {
            unsafe { (*tail).claimed.store(len + 1, Ordering::Relaxed) };
            unsafe { Self::slots(tail).add(len).write(value) };
            return tail;
        }
        unsafe { Self::extended(tail, len, value) }
    }

    /// A leaf holding the 32 items of the full `tail`, whose reference
    /// this takes: they move into it when no other vector shares the
    /// buffer, else they are retained.
    unsafe fn into_node(tail: *mut Self) -> *mut VectorNode {
        if unsafe { (*tail).refcount.load(Ordering::Acquire) } != 1 {
            let node = unsafe { PersistentVector::tail_to_node(tail) };
            unsafe { Self::release(tail) };
            return node;
        }
        let node = VectorNode::new();
        for (slot, &item) in unsafe { Self::items(tail, BRANCHING_FACTOR) }.iter().enumerate() {
            unsafe { (*node).children[slot] = item as *mut u8 };
        }
        unsafe { std::alloc::dealloc(tail as *mut u8, Self::layout((*tail).capacity)) };
        node
    }

    unsafe fn retain(tail: *mut Self) -> *mut Self {
        if !tail.is_null() {
            unsafe { (*tail).refcount.fetch_add(1, Ordering::Relaxed) };
        }
        tail
    }

    unsafe fn release(tail: *mut Self) {
        if !tail.is_null() && crate::value::last_reference(unsafe { &(*tail).refcount }) {
            let claimed = unsafe { (*tail).claimed.load(Ordering::Acquire) };
            for &item in unsafe { Self::items(tail, claimed) } {
                unsafe { crate::value::clorus_release(item) };
            }
            unsafe { std::alloc::dealloc(tail as *mut u8, Self::layout((*tail).capacity)) };
        }
    }

    /// `tail` (a reference to it, which this takes; its first `len`
    /// items) with `value` (its reference taken) added: `tail` itself when
    /// its next slot was free, grown in place when only this reference
    /// holds it, else a copy.
    unsafe fn extended(tail: *mut Self, len: usize, value: *mut Value) -> *mut Self {
        if tail.is_null() {
            return unsafe { Self::with_capacity(&[value], Self::room_for(1)) };
        }
        if unsafe { Self::try_append(tail, len, value) } {
            return tail;
        }
        let capacity = Self::room_for(len + 1);
        let tail = if unsafe { (*tail).refcount.load(Ordering::Acquire) } == 1 && *unsafe { (*tail).claimed.get_mut() } == len {
            let grown = unsafe { std::alloc::realloc(tail as *mut u8, Self::layout((*tail).capacity), Self::layout(capacity).size()) } as *mut Self;
            if grown.is_null() {
                std::alloc::handle_alloc_error(Self::layout(capacity));
            }
            unsafe { (*grown).capacity = capacity };
            grown
        } else {
            let copy = unsafe { Self::copy(tail, len, capacity) };
            unsafe { Self::release(tail) };
            copy
        };
        let appended = unsafe { Self::try_append(tail, len, value) };
        debug_assert!(appended, "a buffer of its own with room has its next slot free");
        tail
    }
}

/// `node` (at `level`; a reference to it, which this takes) as a node
/// only its caller refers to: itself when it is, else a copy sharing its
/// children.
unsafe fn make_mut(node: *mut VectorNode, level: u8) -> *mut VectorNode {
    if unsafe { (*node).refcount.load(Ordering::Acquire) } == 1 {
        return node;
    }
    let copy = unsafe { VectorNode::clone_node(node) };
    for &child in unsafe { (*copy).children.iter() } {
        if level == SHIFT_INCREMENT {
            unsafe { crate::value::clorus_retain(child as *mut Value) };
        } else {
            unsafe { retain_node(child as *mut VectorNode) };
        }
    }
    unsafe { release_node(node, level) };
    copy
}

/// Retain the node `node`, if there is one.
unsafe fn retain_node(node: *mut VectorNode) -> *mut VectorNode {
    if !node.is_null() {
        unsafe { (*node).refcount.fetch_add(1, Ordering::Relaxed) };
    }
    node
}

/// Immutable vector with efficient updates through structural sharing.
#[repr(C)]
pub struct PersistentVector {
    refcount: AtomicU64,
    count: u64,
    /// The trie's depth times 5: 5 is one level (32 elements), 10 two
    /// (1024), and so on.
    shift: u8,
    /// Root of the trie, null while every element is in the tail.
    root: *mut VectorNode,
    /// The last elements, the first `tail_len` of this buffer.
    tail: *mut Tail,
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

    pub fn empty() -> *mut Self {
        Self::with(0, SHIFT_INCREMENT, null_mut(), null_mut(), 0, None)
    }

    /// A vector of these parts, whose references it takes.
    fn with(count: u64, shift: u8, root: *mut VectorNode, tail: *mut Tail, tail_len: u8, prim: Option<crate::array::Kind>) -> *mut Self {
        Box::into_raw(Box::new(PersistentVector { refcount: AtomicU64::new(1), count, shift, root, tail, tail_len, prim }))
    }

    #[inline]
    pub(crate) unsafe fn count(&self) -> u64 {
        self.count
    }

    #[inline]
    pub(crate) unsafe fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// A vector of `items` (borrowed), in order: a literal. Up to 32 fit
    /// one tail exactly; more are added in place.
    pub(crate) unsafe fn from_slice(items: &[*mut Value]) -> *mut Self {
        for &item in items {
            unsafe { crate::value::clorus_retain(item) };
        }
        if items.len() <= BRANCHING_FACTOR {
            let tail = if items.is_empty() { null_mut() } else { unsafe { Tail::new(items) } };
            return Self::with(items.len() as u64, SHIFT_INCREMENT, null_mut(), tail, items.len() as u8, None);
        }
        let vec = Self::empty();
        for &item in items {
            unsafe { Self::conj_mut(vec, item) };
            unsafe { crate::value::clorus_release(item) };
        }
        vec
    }

    /// The vector with `value` (borrowed) added at the end.
    pub(crate) unsafe fn conj(vec: *const Self, value: *mut Value) -> *mut Self {
        let v = unsafe { &*vec };
        unsafe { crate::value::clorus_retain(value) };
        if (v.tail_len as usize) < BRANCHING_FACTOR {
            let tail = unsafe { Tail::extended(Tail::retain(v.tail), v.tail_len as usize, value) };
            return Self::with(v.count + 1, v.shift, unsafe { retain_node(v.root) }, tail, v.tail_len + 1, v.prim);
        }
        // Past its first 32 items a vector's tail fills: it gets all the
        // room at once.
        let (root, shift) = unsafe { Self::root_with_tail(v) };
        Self::with(v.count + 1, shift, root, unsafe { Tail::with_capacity(&[value], BRANCHING_FACTOR) }, 1, v.prim)
    }

    /// Add `value` (borrowed) at the end of `vec`, which only its caller
    /// can see, in place: a transient's `conj!`. Nodes it shares with
    /// other vectors are copied, as `conj` copies them.
    pub(crate) unsafe fn conj_mut(vec: *mut Self, value: *mut Value) {
        let v = unsafe { &mut *vec };
        unsafe { crate::value::clorus_retain(value) };
        if (v.tail_len as usize) < BRANCHING_FACTOR {
            v.tail = unsafe { Tail::extended_unique(v.tail, v.tail_len as usize, value) };
            v.tail_len += 1;
        } else {
            let tree_count = v.count - BRANCHING_FACTOR as u64;
            let leaf = unsafe { Tail::into_node(v.tail) };
            if tree_count == 0 {
                v.root = leaf;
            } else if tree_count >= 1u64 << v.shift {
                let root = VectorNode::new();
                unsafe { (*root).children[0] = v.root as *mut u8 };
                unsafe { (*root).children[1] = Self::push_leaf_mut(null_mut(), v.shift, tree_count, leaf) as *mut u8 };
                v.root = root;
                v.shift += SHIFT_INCREMENT;
            } else {
                v.root = unsafe { Self::push_leaf_mut(v.root, v.shift, tree_count, leaf) };
            }
            v.tail = unsafe { Tail::with_capacity(&[value], BRANCHING_FACTOR) };
            v.tail_len = 1;
        }
        v.count += 1;
    }

    /// `node` (a reference to it, which this takes; null for none; at
    /// `level`) with `leaf` (taken) added for element `count` onward,
    /// changed in place where only this vector refers to it.
    unsafe fn push_leaf_mut(node: *mut VectorNode, level: u8, count: u64, leaf: *mut VectorNode) -> *mut VectorNode {
        if level == SHIFT_INCREMENT {
            return leaf;
        }
        let node = if node.is_null() { VectorNode::new() } else { unsafe { make_mut(node, level) } };
        let subidx = ((count >> (level - SHIFT_INCREMENT)) & 0x1F) as usize;
        let child = unsafe { (*node).children[subidx] } as *mut VectorNode;
        unsafe { (*node).children[subidx] = Self::push_leaf_mut(child, level - SHIFT_INCREMENT, count, leaf) as *mut u8 };
        node
    }

    /// The root (owned) and shift of `v`'s trie with its full tail added
    /// as the last leaf.
    unsafe fn root_with_tail(v: &Self) -> (*mut VectorNode, u8) {
        let tree_count = v.count - v.tail_len as u64;
        if tree_count == 0 {
            return (unsafe { Self::tail_to_node(v.tail) }, SHIFT_INCREMENT);
        }
        if tree_count >= 1u64 << v.shift {
            // The trie is full: a new root a level higher, whose second
            // child is a path down to the new leaf.
            let root = VectorNode::new();
            unsafe { (*root).children[0] = retain_node(v.root) as *mut u8 };
            unsafe { (*root).children[1] = Self::push_tail(null_mut(), v.shift, tree_count, v.tail) as *mut u8 };
            return (root, v.shift + SHIFT_INCREMENT);
        }
        (unsafe { Self::push_tail(v.root, v.shift, tree_count, v.tail) }, v.shift)
    }

    /// A leaf holding the 32 items of a full `tail`.
    unsafe fn tail_to_node(tail: *mut Tail) -> *mut VectorNode {
        let node = VectorNode::new();
        for (slot, &item) in unsafe { Tail::items(tail, BRANCHING_FACTOR) }.iter().enumerate() {
            unsafe { crate::value::clorus_retain(item) };
            unsafe { (*node).children[slot] = item as *mut u8 };
        }
        node
    }

    /// A copy of `node` (at `level`; null for none) with `tail` added as
    /// the leaf for element `count` onward.
    unsafe fn push_tail(node: *mut VectorNode, level: u8, count: u64, tail: *mut Tail) -> *mut VectorNode {
        if level == SHIFT_INCREMENT {
            return unsafe { Self::tail_to_node(tail) };
        }
        let subidx = ((count >> (level - SHIFT_INCREMENT)) & 0x1F) as usize;
        let (new_node, child) = if node.is_null() {
            (VectorNode::new(), null_mut())
        } else {
            let new_node = unsafe { VectorNode::clone_node(node) };
            for (i, &shared) in unsafe { (*node).children.iter() }.enumerate() {
                if i != subidx {
                    unsafe { retain_node(shared as *mut VectorNode) };
                }
            }
            (new_node, unsafe { (*node).children[subidx] } as *mut VectorNode)
        };
        unsafe { (*new_node).children[subidx] = Self::push_tail(child, level - SHIFT_INCREMENT, count, tail) as *mut u8 };
        new_node
    }

    /// The element at `index`, retained; nil when there is none.
    pub(crate) unsafe fn nth(vec: *const Self, index: u64) -> *mut Value {
        let v = unsafe { &*vec };
        if index >= v.count {
            return Value::nil();
        }
        let item = unsafe { Self::item(v, index) };
        unsafe { crate::value::clorus_retain(item) };
        item
    }

    /// The element at `index`, which is in range, borrowed.
    unsafe fn item(v: &Self, index: u64) -> *mut Value {
        let tail_start = v.count - v.tail_len as u64;
        if index >= tail_start {
            return unsafe { Tail::items(v.tail, v.tail_len as usize) }[(index - tail_start) as usize];
        }
        (unsafe { Self::leaf_for(v, index) })[(index & 0x1F) as usize] as *mut Value
    }

    /// The children of the leaf holding element `index`, in the trie.
    unsafe fn leaf_for<'a>(v: &Self, index: u64) -> &'a [*mut u8; BRANCHING_FACTOR] {
        let mut node = v.root;
        let mut level = v.shift;
        while level > SHIFT_INCREMENT {
            node = unsafe { (*node).children[((index >> (level - SHIFT_INCREMENT)) & 0x1F) as usize] } as *mut VectorNode;
            level -= SHIFT_INCREMENT;
        }
        unsafe { &(*node).children }
    }

    /// The items from `index` (below the count) to the end of the leaf or
    /// tail holding it, borrowed: the chunk a vector seq at `index` gives.
    /// They stay where they are, unchanged, while the vector lives.
    pub(crate) unsafe fn chunk_at<'a>(vec: *const Self, index: u64) -> &'a [*mut Value] {
        let v = unsafe { &*vec };
        let tail_start = v.count - v.tail_len as u64;
        if index >= tail_start {
            return &unsafe { Tail::items(v.tail, v.tail_len as usize) }[(index - tail_start) as usize..];
        }
        let leaf = unsafe { Self::leaf_for(v, index) };
        let at = (index & 0x1F) as usize;
        unsafe { std::slice::from_raw_parts((leaf.as_ptr() as *const *mut Value).add(at), BRANCHING_FACTOR - at) }
    }

    /// Call `f` on each element from index `from` (at most the count) in
    /// order, borrowed, a leaf at a time, until it returns false.
    unsafe fn for_each(vec: *const Self, from: u64, mut f: impl FnMut(*mut Value) -> bool) {
        let v = unsafe { &*vec };
        let tail_start = v.count - v.tail_len as u64;
        let mut index = from;
        while index < tail_start {
            for &item in &unsafe { Self::leaf_for(v, index) }[(index & 0x1F) as usize..] {
                if !f(item as *mut Value) {
                    return;
                }
            }
            index = (index | 0x1F) + 1;
        }
        for &item in &unsafe { Tail::items(v.tail, v.tail_len as usize) }[(index - tail_start) as usize..] {
            if !f(item) {
                return;
            }
        }
    }

    /// `reduce` over the elements from index `from` on (see
    /// `crate::interfaces::IReduceInit`).
    pub(crate) unsafe fn reduce_from(
        vec: *const Self,
        from: u64,
        f: *mut Value,
        init: *mut Value,
        reduced: &dyn Fn(*mut Value) -> bool,
    ) -> crate::interfaces::Raises<*mut Value> {
        let mut acc = unsafe { crate::interfaces::retained(init) };
        let mut failed = None;
        let step = |item: *mut Value| match unsafe { crate::function::call(f, &[acc, item]) } {
            Ok(next) => {
                unsafe { crate::value::clorus_release(acc) };
                acc = next;
                !reduced(acc)
            }
            Err(e) => {
                failed = Some(e);
                false
            }
        };
        unsafe { Self::for_each(vec, from, step) };
        match failed {
            Some(e) => {
                unsafe { crate::value::clorus_release(acc) };
                Err(e)
            }
            None => Ok(acc),
        }
    }

    /// The vector with the element at `index` (in range, else null)
    /// replaced by `value` (borrowed).
    pub(crate) unsafe fn assoc(vec: *const Self, index: u64, value: *mut Value) -> *mut Self {
        let v = unsafe { &*vec };
        if index >= v.count {
            return null_mut();
        }
        unsafe { crate::value::clorus_retain(value) };
        let tail_start = v.count - v.tail_len as u64;
        if index >= tail_start {
            let tail = unsafe { Tail::copy(v.tail, v.tail_len as usize, (*v.tail).capacity) };
            let slot = unsafe { Tail::slots(tail).add((index - tail_start) as usize) };
            unsafe { crate::value::clorus_release(*slot) };
            unsafe { *slot = value };
            return Self::with(v.count, v.shift, unsafe { retain_node(v.root) }, tail, v.tail_len, v.prim);
        }
        let root = unsafe { Self::do_assoc(v.root, v.shift, index, value) };
        Self::with(v.count, v.shift, root, unsafe { Tail::retain(v.tail) }, v.tail_len, v.prim)
    }

    /// The vector without its last element, as Clojure's pop: O(log n),
    /// sharing everything but the path to the last leaf. None when empty.
    pub(crate) unsafe fn pop(vec: *const Self) -> Option<*mut Self> {
        let v = unsafe { &*vec };
        match v.count {
            0 => return None,
            1 => return Some(Self::empty_of(v.prim)),
            _ => {}
        }
        if v.tail_len > 1 {
            // The last element is in the tail: share it, one shorter.
            return Some(Self::with(v.count - 1, v.shift, unsafe { retain_node(v.root) }, unsafe { Tail::retain(v.tail) }, v.tail_len - 1, v.prim));
        }
        // The tail holds only the last element: the trie's last leaf,
        // which is full, becomes the tail, and the trie loses that leaf.
        let last = v.count - 2;
        let leaf: Vec<*mut Value> = unsafe { Self::leaf_for(v, last) }.iter().map(|&item| item as *mut Value).collect();
        for &item in &leaf {
            unsafe { crate::value::clorus_retain(item) };
        }
        let tail = unsafe { Tail::new(&leaf) };
        let mut root = unsafe { Self::pop_tail(v.root, v.shift, last) };
        let mut shift = v.shift;
        if root.is_null() {
            shift = SHIFT_INCREMENT;
        } else if shift > SHIFT_INCREMENT && unsafe { (*root).children[1].is_null() } {
            // One child left: it is the root, a level lower. The new root
            // node holds the only reference this vector has to it.
            let only = unsafe { (*root).children[0] } as *mut VectorNode;
            drop(unsafe { Box::from_raw(root) });
            root = only;
            shift -= SHIFT_INCREMENT;
        }
        Some(Self::with(v.count - 1, shift, root, tail, BRANCHING_FACTOR as u8, v.prim))
    }

    /// `node` (at `level`) without the leaf holding element `last`, its
    /// last: a new node sharing the other children, or null when nothing
    /// is left.
    unsafe fn pop_tail(node: *mut VectorNode, level: u8, last: u64) -> *mut VectorNode {
        if level == SHIFT_INCREMENT {
            return null_mut();
        }
        let subidx = ((last >> (level - SHIFT_INCREMENT)) & 0x1F) as usize;
        let child = unsafe { (*node).children[subidx] } as *mut VectorNode;
        let new_child = unsafe { Self::pop_tail(child, level - SHIFT_INCREMENT, last) };
        if new_child.is_null() && subidx == 0 {
            return null_mut();
        }
        let new_node = unsafe { VectorNode::clone_node(node) };
        for (i, &shared) in unsafe { (*node).children.iter() }.enumerate() {
            if i != subidx {
                unsafe { retain_node(shared as *mut VectorNode) };
            }
        }
        unsafe { (*new_node).children[subidx] = new_child as *mut u8 };
        new_node
    }

    /// A copy of the path to element `index` with it set to `value`
    /// (whose reference it takes), sharing the rest.
    unsafe fn do_assoc(node: *mut VectorNode, level: u8, index: u64, value: *mut Value) -> *mut VectorNode {
        let new_node = unsafe { VectorNode::clone_node(node) };
        if level == SHIFT_INCREMENT {
            let slot = (index & 0x1F) as usize;
            for (i, &item) in unsafe { (*node).children.iter() }.enumerate() {
                if i != slot {
                    unsafe { crate::value::clorus_retain(item as *mut Value) };
                }
            }
            unsafe { (*new_node).children[slot] = value as *mut u8 };
        } else {
            let slot = ((index >> (level - SHIFT_INCREMENT)) & 0x1F) as usize;
            for (i, &child) in unsafe { (*node).children.iter() }.enumerate() {
                if i != slot {
                    unsafe { retain_node(child as *mut VectorNode) };
                }
            }
            let child = unsafe { (*node).children[slot] } as *mut VectorNode;
            unsafe { (*new_node).children[slot] = Self::do_assoc(child, level - SHIFT_INCREMENT, index, value) as *mut u8 };
        }
        new_node
    }
}

unsafe fn release_node(node: *mut VectorNode, level: u8) {
    if node.is_null() || !crate::value::last_reference(unsafe { &(*node).refcount }) {
        return;
    }
    for &child in unsafe { (*node).children.iter() } {
        if level == SHIFT_INCREMENT {
            if !child.is_null() {
                unsafe { crate::value::clorus_release(child as *mut Value) };
            }
        } else {
            unsafe { release_node(child as *mut VectorNode, level - SHIFT_INCREMENT) };
        }
    }
    drop(unsafe { Box::from_raw(node) });
}

pub(crate) unsafe fn release_vector(vec: *mut PersistentVector) {
    if vec.is_null() || !crate::value::last_reference(unsafe { &(*vec).refcount }) {
        return;
    }
    unsafe { release_node((*vec).root, (*vec).shift) };
    unsafe { Tail::release((*vec).tail) };
    drop(unsafe { Box::from_raw(vec) });
}

// FFI functions for LLVM

#[no_mangle]
pub extern "C" fn clorus_vector_empty() -> *mut Value {
    let vec = PersistentVector::empty();
    Value::from_ptr(ValueTag::Vector, vec as *mut u8)
}

/// # Safety
///
/// `vec_val` and `elem` are live values (`vec_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_conj(vec_val: *mut Value, elem: *mut Value) -> *mut Value {
    if vec_val.is_null() {
        return clorus_vector_empty();
    }

    {
        let vec_ptr = unsafe { (*vec_val).as_ptr() } as *mut PersistentVector;
        let Some(prim) = (unsafe { (*vec_ptr).prim }) else {
            return Value::from_ptr(ValueTag::Vector, unsafe { PersistentVector::conj(vec_ptr, elem) } as *mut u8);
        };
        match unsafe { cast(prim, elem) } {
            Ok(elem) => {
                let new_vec = unsafe { PersistentVector::conj(vec_ptr, elem) };
                unsafe { crate::value::clorus_release(elem) };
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
    let cast: unsafe extern "C" fn(*mut Value) -> *mut Value = match prim {
        Kind::Long => a::clorus_to_long,
        Kind::Int => a::clorus_to_int,
        Kind::Short => a::clorus_to_short,
        Kind::Byte => a::clorus_to_byte,
        Kind::Char => a::clorus_to_char,
        Kind::Double => a::clorus_to_double,
        Kind::Float => a::clorus_to_float,
        Kind::Boolean => return Ok(Value::boolean(unsafe { crate::value::clorus_is_truthy(x) } != 0)),
        Kind::Object => {
            unsafe { crate::value::clorus_retain(x) };
            return Ok(x);
        }
    };
    let elem = unsafe { cast(x) };
    if crate::error::is_exception(elem) {
        Err(elem)
    } else {
        Ok(elem)
    }
}

/// `(vector-of t)`: an empty vector whose elements are of type `t`, a
/// keyword (`:long`, `:int`, `:short`, `:byte`, `:char`, `:double`,
/// `:float`, `:boolean`). Borrows `t`.
///
/// # Safety
///
/// `t` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_typed_vector(t: *mut Value) -> *mut Value {
    let kind = (!t.is_null() && unsafe { crate::value::tag_of(t) } == ValueTag::Keyword)
        .then(|| crate::array::Kind::named(unsafe { (*t).as_keyword() }))
        .filter(|k| *k != crate::array::Kind::Object);
    match kind {
        Some(kind) => Value::from_ptr(ValueTag::Vector, PersistentVector::empty_of(Some(kind)) as *mut u8),
        None => crate::error::raise(
            crate::error::Kind::IllegalArgument,
            &unsafe { format!("Unrecognized type {}", crate::printer::print(t, crate::string::PrintMode::Readable).unwrap_or_default()) },
        ),
    }
}

/// Whether `v` is a vector `vector-of` made.
/// The vector `v` is, when nothing else refers to it, so that its holder
/// may change it in place: `v` is the value's only reference and no other
/// value shares the vector. Not for a typed vector, whose additions are
/// cast, nor a map entry.
pub(crate) unsafe fn owned_only(v: *mut Value) -> Option<*mut PersistentVector> {
    if v.is_null() || unsafe { crate::value::tag_of(v) } != ValueTag::Vector || !unsafe { crate::value::header_of(v) }.is_unique() || unsafe { crate::value::header_of(v) }.is_map_entry() {
        return None;
    }
    let vec = unsafe { vector_of(v) };
    (unsafe { (*vec).refcount.load(Ordering::Acquire) } == 1 && unsafe { (*vec).prim.is_none() }).then_some(vec)
}

pub(crate) unsafe fn is_typed(v: *mut Value) -> bool {
    !v.is_null() && unsafe { crate::value::tag_of(v) } == ValueTag::Vector && unsafe { (*vector_of(v)).prim.is_some() }
}

/// # Safety
///
/// `vec_val` is a live value (`vec_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_nth(vec_val: *mut Value, index: u64) -> *mut Value {
    if vec_val.is_null() {
        return Value::nil();
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        PersistentVector::nth(vec_ptr, index)
    }
}

/// # Safety
///
/// `vec_val` and `elem` are live values (`vec_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_assoc(
    vec_val: *mut Value,
    index: u64,
    elem: *mut Value,
) -> *mut Value {
    if vec_val.is_null() {
        return Value::nil();
    }

    {
        let vec_ptr = unsafe { (*vec_val).as_ptr() } as *mut PersistentVector;
        let elem = match unsafe { (*vec_ptr).prim } {
            Some(prim) => match unsafe { cast(prim, elem) } {
                Ok(elem) => elem,
                Err(error) => return error,
            },
            None => {
                unsafe { crate::value::clorus_retain(elem) };
                elem
            }
        };
        let new_vec = unsafe { PersistentVector::assoc(vec_ptr, index, elem) };
        unsafe { crate::value::clorus_release(elem) };
        if new_vec.is_null() {
            return Value::nil();
        }
        Value::from_ptr(ValueTag::Vector, new_vec as *mut u8)
    }
}

/// `(pop v)` of a vector: it without its last element, or the error
/// Clojure raises when it is empty. Borrows `vec_val`.
///
/// # Safety
///
/// `vec_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_pop(vec_val: *mut Value) -> *mut Value {
    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        match PersistentVector::pop(vec_ptr) {
            Some(popped) => crate::value::keeping_meta(vec_val, Value::from_ptr(ValueTag::Vector, popped as *mut u8)),
            None => crate::error::raise(crate::error::Kind::IllegalState, "Can't pop empty vector"),
        }
    }
}

/// # Safety
///
/// `vec_val` is a live value (`vec_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_count(vec_val: *mut Value) -> u64 {
    if vec_val.is_null() {
        return 0;
    }

    unsafe {
        let vec_ptr = (*vec_val).as_ptr() as *mut PersistentVector;
        (*vec_ptr).count()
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
        let vector = unsafe { (*this).as_ptr() } as *mut PersistentVector;
        unsafe { (*vector).refcount.fetch_add(1, Ordering::Relaxed) };
        Ok(Value::from_ptr(ValueTag::Vector, vector as *mut u8))
    }
}

unsafe fn vector_of(this: *mut Value) -> *mut PersistentVector {
    (unsafe { (*this).as_ptr() }) as *mut PersistentVector
}

/// The item at `index`, if the vector has one there.
unsafe fn item_at(this: *mut Value, index: i64) -> Option<*mut Value> {
    let vec = unsafe { vector_of(this) };
    (0..unsafe { (*vec).count() } as i64).contains(&index).then(|| unsafe { PersistentVector::nth(vec, index as u64) })
}

impl ValueType for VectorType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn idrop(&self) -> Option<&dyn crate::interfaces::IDrop> {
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
    fn reducible(&self) -> Option<&dyn crate::interfaces::IReduceInit> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl crate::interfaces::IDrop for VectorType {
    /// A seq over the vector from `n` on, sharing it, as Clojure's
    /// `PersistentVector.drop`.
    unsafe fn drop(&self, this: *mut Value, n: u64) -> Raises<*mut Value> {
        let vector = unsafe { (*this).as_ptr() } as *mut PersistentVector;
        Ok(if n < unsafe { (*vector).count() } { unsafe { Value::from_vector_seq(this, n) } } else { Value::nil() })
    }
}

impl crate::interfaces::IReduceInit for VectorType {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        unsafe { PersistentVector::reduce_from(vector_of(this), 0, f, init, reduced) }
    }
}

impl Seqable for VectorType {
    /// A cursor into the vector: no copy.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(if unsafe { (*vector_of(this)).is_empty() } { Value::nil() } else { unsafe { Value::from_vector_seq(this, 0) } })
    }
}

impl Counted for VectorType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { (*vector_of(this)).count() } as i64)
    }
}

impl Indexed for VectorType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        Ok(unsafe { item_at(this, index) })
    }
}

impl ILookup for VectorType {
    /// An integer key is an index; any other key is absent.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(unsafe { index_of(key) }.and_then(|i| unsafe { item_at(this, i) }))
    }
}

impl ContainsKey for VectorType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        Ok(unsafe { index_of(key) }.is_some_and(|i| (0..unsafe { (*vector_of(this)).count() } as i64).contains(&i)))
    }
}

impl Associative for VectorType {
    /// The item at index `key` replaced, or added when `key` is the count.
    unsafe fn assoc(&self, this: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
        let Some(index) = (unsafe { index_of(key) }) else {
            return Err(crate::error::raise(crate::error::Kind::IllegalArgument, "Key must be integer"));
        };
        let count = unsafe { (*vector_of(this)).count() } as i64;
        if index == count {
            Ok(unsafe { clorus_vector_conj(this, val) })
        } else if (0..count).contains(&index) {
            Ok(unsafe { clorus_vector_assoc(this, index as u64, val) })
        } else {
            Err(crate::error::index(index, count))
        }
    }
}

impl IPersistentCollection for VectorType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { clorus_vector_conj(this, item) })
    }
    /// An empty vector of the same element type.
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(Value::from_ptr(ValueTag::Vector, PersistentVector::empty_of(unsafe { (*vector_of(this)).prim }) as *mut u8))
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

        {
            let val1 = Value::double(1.0);
            let vec1 = unsafe { PersistentVector::conj(vec, val1) };
            unsafe { assert_eq!((*vec1).count(), 1); }

            let val2 = Value::double(2.0);
            let vec2 = unsafe { PersistentVector::conj(vec1, val2) };
            unsafe { assert_eq!((*vec2).count(), 2); }

            // Original vector still empty
            unsafe { assert_eq!((*vec).count(), 0); }

            unsafe { release_vector(vec) };
            unsafe { release_vector(vec1) };
            unsafe { release_vector(vec2) };
        }
    }

    #[test]
    fn test_nth() {
        let vec = PersistentVector::empty();

        {
            let mut current = vec;
            for i in 0..10 {
                let val = Value::double(i as f64);
                current = unsafe { PersistentVector::conj(current, val) };
            }

            // Check all elements
            for i in 0..10 {
                let val = unsafe { PersistentVector::nth(current, i) };
                unsafe { assert_eq!((*val).as_double(), i as f64); }
                unsafe { crate::value::clorus_release(val) };
            }

            unsafe { release_vector(current) };
        }
    }

    #[test]
    fn test_conj_large() {
        // Test with more than 32 elements (forces tree creation)
        let vec = PersistentVector::empty();

        {
            let mut current = vec;
            for i in 0..100 {
                let val = Value::double(i as f64);
                current = unsafe { PersistentVector::conj(current, val) };
            }

            unsafe { assert_eq!((*current).count(), 100); }

            // Verify all elements
            for i in 0..100 {
                let val = unsafe { PersistentVector::nth(current, i) };
                unsafe { assert_eq!((*val).as_double(), i as f64); }
                unsafe { crate::value::clorus_release(val) };
            }

            unsafe { release_vector(current) };
        }
    }

    #[test]
    fn test_assoc() {
        let vec = PersistentVector::empty();

        {
            let mut current = vec;
            for i in 0..10 {
                let val = Value::double(i as f64);
                current = unsafe { PersistentVector::conj(current, val) };
            }

            // Update element at index 5
            let new_val = Value::double(99.0);
            let vec2 = unsafe { PersistentVector::assoc(current, 5, new_val) };

            // Original unchanged
            let val = unsafe { PersistentVector::nth(current, 5) };
            unsafe { assert_eq!((*val).as_double(), 5.0); }
            unsafe { crate::value::clorus_release(val) };

            // New vector has updated value
            let val = unsafe { PersistentVector::nth(vec2, 5) };
            unsafe { assert_eq!((*val).as_double(), 99.0); }
            unsafe { crate::value::clorus_release(val) };

            unsafe { release_vector(current) };
            unsafe { release_vector(vec2) };
        }
    }

    #[test]
    fn test_assoc_out_of_bounds_returns_null_ptr() {
        let vec = PersistentVector::empty();

        {
            let mut current = vec;
            for i in 0..4 {
                let val = Value::double(i as f64);
                current = unsafe { PersistentVector::conj(current, val) };
            }

            let new_val = Value::double(99.0);
            let vec2 = unsafe { PersistentVector::assoc(current, 99, new_val) };
            assert!(vec2.is_null());

            // assoc retains only on in-bounds path; release our test value.
            unsafe { crate::value::clorus_release(new_val) };
            unsafe { release_vector(current) };
        }
    }

    #[test]
    fn pops_every_size_back_to_empty() {
        for n in [1u64, 2, 31, 32, 33, 64, 65, 1024, 1056, 1057, 33 * 1024 + 40] {
            let mut vec = PersistentVector::empty();
            for i in 0..n {
                let v = Value::long(i as i64);
                let next = unsafe { PersistentVector::conj(vec, v) };
                unsafe { crate::value::clorus_release(v) };
                unsafe { release_vector(vec) };
                vec = next;
            }
            for size in (0..n).rev() {
                let popped = unsafe { PersistentVector::pop(vec) }.expect("non-empty");
                unsafe { assert_eq!((*popped).count(), size); }
                for i in [0, size / 2, size.saturating_sub(1)] {
                    if i < size {
                        let v = unsafe { PersistentVector::nth(popped, i) };
                        unsafe { assert_eq!(crate::value::long_of(v), i as i64, "n={n} size={size} i={i}"); }
                        unsafe { crate::value::clorus_release(v) };
                    }
                }
                // The original is unchanged.
                let last = unsafe { PersistentVector::nth(vec, size) };
                unsafe { assert_eq!(crate::value::long_of(last), size as i64); }
                unsafe { crate::value::clorus_release(last) };
                unsafe { release_vector(vec) };
                vec = popped;
            }
            unsafe { assert!(PersistentVector::pop(vec).is_none()); }
            unsafe { release_vector(vec) };
        }
    }

    #[test]
    fn test_structural_sharing() {
        let vec1 = PersistentVector::empty();

        {
            let mut current = vec1;
            // Fill exactly 64 elements - this fills tree and tail completely
            for i in 0..64 {
                let val = Value::double(i as f64);
                current = unsafe { PersistentVector::conj(current, val) };
            }
            // At this point: tree=[0..31], tail=[32..63] (full)

            // Add 65th element - this pushes tail to tree, creating new root
            let val = Value::double(64.0);
            let vec2 = unsafe { PersistentVector::conj(current, val) };
            // Now vec2: tree=[0..63], tail=[64]

            // Both vectors should share most nodes
            // Verify by checking root is different (path copying)
            unsafe { assert_ne!((*current).root, (*vec2).root); }

            unsafe { release_vector(current) };
            unsafe { release_vector(vec2) };
        }
    }
}
