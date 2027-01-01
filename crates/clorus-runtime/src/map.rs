//! Persistent HashMap implementation for Clorus
//!
//! A hash array mapped trie (HAMT): 32-way branching (5 bits of the key's
//! hash per level), path copying for updates, structural sharing between
//! versions. Same shape as `PersistentVector`'s trie, keyed by hash instead
//! of index. `assoc`/`dissoc` never mutate an existing map -- every update
//! returns a new map, and unrelated subtrees are shared (refcounted) rather
//! than copied.
//!
//! Two keys whose hashes collide at a level split into a two-level branch;
//! if their hashes still collide once all 32 hash bits are exhausted (7
//! levels), they fall back to a small linear collision bucket.
//!
//! As in Clojure, a map of at most `ARRAY_MAP_LIMIT` entries is an array map
//! instead: its entries in the order their keys were added, searched
//! linearly. Adding a key past the limit moves the map into the trie, where
//! it stays.

use std::sync::Arc;
use crate::value::Value;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

const BITS: u32 = 5;
const BRANCHING: usize = 32;
const MASK: u64 = 0x1F;
/// ceil(32 / 5): the trie addresses all 32 bits of a hash in this many
/// levels (level 6 shifts by 30, covering the last 2 bits), as Clojure's;
/// keys whose hashes are equal past them share a collision bucket.
const MAX_LEVELS: u32 = 7;
/// The most entries an array map holds, as Clojure's `PersistentArrayMap`.
pub(crate) const ARRAY_MAP_LIMIT: usize = 8;

#[inline]
fn level_index(hash: u64, level: u32) -> usize {
    let shift = level * BITS;
    if shift >= 64 {
        return 0;
    }
    ((hash >> shift) & MASK) as usize
}

#[derive(Clone, Copy)]
enum Child {
    Empty,
    Entry(*mut Value, *mut Value),
    Node(*mut MapNode),
    Collision(*mut CollisionNode),
}

#[inline]
unsafe fn retain_child(child: Child) {
    match child {
        Child::Empty => {}
        Child::Entry(k, v) => {
            unsafe { crate::value::clorus_retain(k) };
            unsafe { crate::value::clorus_retain(v) };
        }
        Child::Node(n) => {
            unsafe { (*n).refcount.fetch_add(1, Ordering::Relaxed) };
        }
        Child::Collision(c) => {
            unsafe { (*c).refcount.fetch_add(1, Ordering::Relaxed) };
        }
    }
}

#[inline]
unsafe fn release_child(child: Child) {
    match child {
        Child::Empty => {}
        Child::Entry(k, v) => {
            unsafe { crate::value::clorus_release(k) };
            unsafe { crate::value::clorus_release(v) };
        }
        Child::Node(n) => unsafe { release_node(n) },
        Child::Collision(c) => unsafe { release_collision(c) },
    }
}

unsafe fn collect_child(child: Child, out: &mut Vec<(*mut Value, *mut Value)>) {
    match child {
        Child::Empty => {}
        Child::Entry(k, v) => out.push((k, v)),
        Child::Node(n) => unsafe { collect_node(n, out) },
        Child::Collision(c) => out.extend(unsafe { (*c).entries.iter() }.copied()),
    }
}

unsafe fn lookup_child(child: Child, hash: u64, key: *mut Value, level: u32) -> Option<*mut Value> {
    match child {
        Child::Empty => None,
        Child::Entry(k, v) => {
            if unsafe { crate::value::clorus_equals(k, key) } {
                Some(v)
            } else {
                None
            }
        }
        Child::Node(n) => unsafe { lookup(n, level + 1, hash, key) },
        Child::Collision(c) => (unsafe { (*c)
            .entries
            .iter() })
            .find(|(k, _)| unsafe { crate::value::clorus_equals(*k, key) })
            .map(|(_, v)| *v),
    }
}

/// Internal trie node: 32 slots, each empty / a single entry / a child node
/// / a collision bucket.
struct MapNode {
    refcount: AtomicU64,
    children: [Child; BRANCHING],
}

impl MapNode {
    fn new() -> *mut Self {
        Box::into_raw(Box::new(MapNode {
            refcount: AtomicU64::new(1),
            children: [Child::Empty; BRANCHING],
        }))
    }

    unsafe fn clone_node(node: *const Self) -> *mut Self {
        let new_node = Self::new();
        for i in 0..BRANCHING {
            unsafe { (*new_node).children[i] = (*node).children[i] };
        }
        new_node
    }
}

/// Small linear bucket for keys whose 32-bit hashes are identical. Always rebuilt fresh on write, same persistence discipline as
/// the trie nodes above it.
struct CollisionNode {
    refcount: AtomicU64,
    hash: u64,
    entries: Vec<(*mut Value, *mut Value)>,
}

impl CollisionNode {
    fn new(hash: u64, entries: Vec<(*mut Value, *mut Value)>) -> *mut Self {
        Box::into_raw(Box::new(CollisionNode {
            refcount: AtomicU64::new(1),
            hash,
            entries,
        }))
    }
}

unsafe fn release_node(node: *mut MapNode) {
    if node.is_null() {
        return;
    }
    if crate::value::last_reference(unsafe { &(*node).refcount }) {
        for i in 0..BRANCHING {
            unsafe { release_child((*node).children[i]) };
        }
        drop(unsafe { Box::from_raw(node) });
    }
}

unsafe fn release_collision(node: *mut CollisionNode) {
    if node.is_null() {
        return;
    }
    if crate::value::last_reference(unsafe { &(*node).refcount }) {
        for (k, v) in unsafe { (*node).entries.iter() } {
            unsafe { crate::value::clorus_release(*k) };
            unsafe { crate::value::clorus_release(*v) };
        }
        drop(unsafe { Box::from_raw(node) });
    }
}

unsafe fn collect_node(node: *mut MapNode, out: &mut Vec<(*mut Value, *mut Value)>) {
    if node.is_null() {
        return;
    }
    for i in 0..BRANCHING {
        unsafe { collect_child((*node).children[i], out) };
    }
}

unsafe fn lookup(node: *mut MapNode, level: u32, hash: u64, key: *mut Value) -> Option<*mut Value> {
    if node.is_null() {
        return None;
    }
    let idx = level_index(hash, level);
    unsafe { lookup_child((*node).children[idx], hash, key, level) }
}

/// Build the subtree distinguishing two different keys that collided at
/// the parent's level. `k1`/`v1` are moved in (already owned by the
/// caller, no retain); `k2`/`v2` are a new insert and must be retained.
unsafe fn build_branch_for_two(
    k1: *mut Value,
    v1: *mut Value,
    hash1: u64,
    k2: *mut Value,
    v2: *mut Value,
    hash2: u64,
    level: u32,
) -> Child {
    if level >= MAX_LEVELS {
        unsafe { crate::value::clorus_retain(k2) };
        unsafe { crate::value::clorus_retain(v2) };
        let bucket = CollisionNode::new(hash1, vec![(k1, v1), (k2, v2)]);
        return Child::Collision(bucket);
    }

    let idx1 = level_index(hash1, level);
    let idx2 = level_index(hash2, level);
    let node = MapNode::new();

    if idx1 == idx2 {
        let child = unsafe { build_branch_for_two(k1, v1, hash1, k2, v2, hash2, level + 1) };
        unsafe { (*node).children[idx1] = child };
    } else {
        unsafe { crate::value::clorus_retain(k2) };
        unsafe { crate::value::clorus_retain(v2) };
        unsafe { (*node).children[idx1] = Child::Entry(k1, v1) };
        unsafe { (*node).children[idx2] = Child::Entry(k2, v2) };
    }

    Child::Node(node)
}

/// Persistently insert/update `key` -> `val` starting at `node` (may be
/// null for an empty subtree). Returns the new subtree root; `is_new_key`
/// is set to true iff this insert grew the map's count.
unsafe fn insert(
    node: *mut MapNode,
    level: u32,
    hash: u64,
    key: *mut Value,
    val: *mut Value,
    is_new_key: &mut bool,
) -> *mut MapNode {
    let idx = level_index(hash, level);
    let new_node = if node.is_null() {
        MapNode::new()
    } else {
        unsafe { MapNode::clone_node(node) }
    };
    let existing = if node.is_null() {
        Child::Empty
    } else {
        unsafe { (*node).children[idx] }
    };

    match existing {
        Child::Empty => {
            unsafe { crate::value::clorus_retain(key) };
            unsafe { crate::value::clorus_retain(val) };
            unsafe { (*new_node).children[idx] = Child::Entry(key, val) };
            *is_new_key = true;
        }
        Child::Entry(k, v) => {
            if unsafe { crate::value::clorus_equals(k, key) } {
                // The key already there stays, as in Clojure; only the
                // value is replaced. new_node's slot is its own, so it
                // takes its own references; `node`, untouched, keeps and
                // will release its (k, v).
                unsafe { crate::value::clorus_retain(k) };
                unsafe { crate::value::clorus_retain(val) };
                unsafe { (*new_node).children[idx] = Child::Entry(k, val) };
                *is_new_key = false;
            } else {
                // k, v are being duplicated from node's slot into a second,
                // independent branch reachable from new_node -- node still
                // owns its own reference, so this duplication needs its own
                // retain (build_branch_for_two already retains key/val).
                unsafe { crate::value::clorus_retain(k) };
                unsafe { crate::value::clorus_retain(v) };
                let existing_hash = unsafe { crate::hash::clorus_hash(k) };
                unsafe { (*new_node).children[idx] =
                    build_branch_for_two(k, v, existing_hash, key, val, hash, level + 1) };
                *is_new_key = true;
            }
        }
        Child::Node(child) => {
            let new_child = unsafe { insert(child, level + 1, hash, key, val, is_new_key) };
            unsafe { (*new_node).children[idx] = Child::Node(new_child) };
        }
        Child::Collision(bucket) => {
            let bucket_ref = unsafe { &*bucket };
            let mut found = false;
            let mut new_entries = Vec::with_capacity(bucket_ref.entries.len() + 1);
            for &(k, v) in bucket_ref.entries.iter() {
                if unsafe { crate::value::clorus_equals(k, key) } {
                    // As in the Entry case: the key stays, the value is
                    // replaced; `bucket`, untouched, keeps its (k, v).
                    unsafe { crate::value::clorus_retain(k) };
                    unsafe { crate::value::clorus_retain(val) };
                    new_entries.push((k, val));
                    found = true;
                } else {
                    unsafe { crate::value::clorus_retain(k) };
                    unsafe { crate::value::clorus_retain(v) };
                    new_entries.push((k, v));
                }
            }
            if !found {
                unsafe { crate::value::clorus_retain(key) };
                unsafe { crate::value::clorus_retain(val) };
                new_entries.push((key, val));
            }
            unsafe { (*new_node).children[idx] = Child::Collision(CollisionNode::new(bucket_ref.hash, new_entries)) };
            *is_new_key = !found;
        }
    }

    if !node.is_null() {
        for i in 0..BRANCHING {
            if i == idx {
                continue;
            }
            unsafe { retain_child((*new_node).children[i]) };
        }
    }

    new_node
}

/// `node`, owned (null for an empty subtree), made safe to change: itself
/// when no other map shares it, else a copy, sharing its children, with the
/// reference to `node` given up.
unsafe fn unshared_node(node: *mut MapNode) -> *mut MapNode {
    if node.is_null() {
        return MapNode::new();
    }
    if unsafe { (*node).refcount.load(Ordering::Acquire) } == 1 {
        return node;
    }
    let copy = unsafe { MapNode::clone_node(node) };
    for i in 0..BRANCHING {
        unsafe { retain_child((*copy).children[i]) };
    }
    unsafe { release_node(node) };
    copy
}

/// `key` -> `val` put into the subtree `node`, owned (null when empty),
/// changing in place every node on the path that no other map shares and
/// copying the ones that are: a transient's edit, as Clojure's, where only
/// what the transient owns is written. Returns the subtree, owned;
/// `is_new_key` says whether the count grew. An equal key already there
/// stays, as in Clojure.
unsafe fn insert_mut(
    node: *mut MapNode,
    level: u32,
    hash: u64,
    key: *mut Value,
    val: *mut Value,
    is_new_key: &mut bool,
) -> *mut MapNode {
    let node = unsafe { unshared_node(node) };
    let idx = level_index(hash, level);
    let slot = unsafe { &mut (*node).children[idx] };
    match *slot {
        Child::Empty => {
            unsafe { crate::value::clorus_retain(key) };
            unsafe { crate::value::clorus_retain(val) };
            *slot = Child::Entry(key, val);
            *is_new_key = true;
        }
        Child::Entry(k, v) => {
            if unsafe { crate::value::clorus_equals(k, key) } {
                unsafe { crate::value::clorus_retain(val) };
                unsafe { crate::value::clorus_release(v) };
                *slot = Child::Entry(k, val);
                *is_new_key = false;
            } else {
                // The entry moves, with its references, into the branch.
                *slot = unsafe { build_branch_for_two(k, v, crate::hash::clorus_hash(k), key, val, hash, level + 1) };
                *is_new_key = true;
            }
        }
        Child::Node(child) => {
            *slot = Child::Node(unsafe { insert_mut(child, level + 1, hash, key, val, is_new_key) });
        }
        Child::Collision(bucket) => {
            let bucket = if unsafe { (*bucket).refcount.load(Ordering::Acquire) } == 1 {
                bucket
            } else {
                let copy = CollisionNode::new(unsafe { (*bucket).hash }, unsafe { retained((*bucket).entries.iter().copied()) });
                unsafe { release_collision(bucket) };
                copy
            };
            let entries = unsafe { &mut (*bucket).entries };
            unsafe { crate::value::clorus_retain(val) };
            match entries.iter_mut().find(|(k, _)| unsafe { crate::value::clorus_equals(*k, key) }) {
                Some(entry) => {
                    unsafe { crate::value::clorus_release(entry.1) };
                    entry.1 = val;
                    *is_new_key = false;
                }
                None => {
                    unsafe { crate::value::clorus_retain(key) };
                    entries.push((key, val));
                    *is_new_key = true;
                }
            }
            *slot = Child::Collision(bucket);
        }
    }
    node
}

/// Persistently remove `key` from the subtree `node`. Returns `None` when
/// the key is absent (the subtree is unchanged and nothing is allocated),
/// else the new subtree, owned by the caller: `Child::Empty` when nothing
/// is left in it, a lone entry for the parent to hold in its slot, or a
/// node. Only the path to the key is copied; the rest is shared.
unsafe fn remove(node: *mut MapNode, level: u32, hash: u64, key: *mut Value) -> Option<Child> {
    if node.is_null() {
        return None;
    }
    let idx = level_index(hash, level);
    let replacement = match unsafe { (*node).children[idx] } {
        Child::Empty => return None,
        Child::Entry(k, _) => {
            if !unsafe { crate::value::clorus_equals(k, key) } {
                return None;
            }
            Child::Empty
        }
        Child::Node(child) => (unsafe { remove(child, level + 1, hash, key) })?,
        Child::Collision(bucket) => {
            let entries = unsafe { &(*bucket).entries };
            let at = entries.iter().position(|(k, _)| unsafe { crate::value::clorus_equals(*k, key) })?;
            let rest: Vec<_> = entries
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != at)
                .map(|(_, &(k, v))| {
                    unsafe { crate::value::clorus_retain(k) };
                    unsafe { crate::value::clorus_retain(v) };
                    (k, v)
                })
                .collect();
            match rest.as_slice() {
                [] => Child::Empty,
                [(k, v)] => {
                    let child = Child::Entry(*k, *v);
                    std::mem::forget(rest);
                    child
                }
                _ => Child::Collision(CollisionNode::new(unsafe { (*bucket).hash }, rest)),
            }
        }
    };
    // Collapse as Clojure does: a node left empty disappears, and a node
    // left with a single entry gives the entry to its parent (an entry may
    // sit at any level: lookups compare keys). A subtree never moves up, as
    // its slots are indexed by its own level's hash bits.
    let remaining = (0..BRANCHING)
        .map(|i| if i == idx { replacement } else { unsafe { (*node).children[i] } })
        .filter(|c| !matches!(c, Child::Empty))
        .count();
    if remaining == 0 {
        return Some(Child::Empty);
    }
    if remaining == 1 {
        let only = (0..BRANCHING)
            .map(|i| if i == idx { replacement } else { unsafe { (*node).children[i] } })
            .find(|c| !matches!(c, Child::Empty))
            .unwrap_or(Child::Empty);
        if let Child::Entry(..) = only {
            if !matches!(replacement, Child::Entry(..)) {
                unsafe { retain_child(only) };
            }
            return Some(only);
        }
    }
    let new_node = MapNode::new();
    for i in 0..BRANCHING {
        if i == idx {
            unsafe { (*new_node).children[i] = replacement };
        } else {
            unsafe { (*new_node).children[i] = (*node).children[i] };
            unsafe { retain_child((*node).children[i]) };
        }
    }
    Some(Child::Node(new_node))
}

/// A copy of `entries` with every key and value retained: the entries of a
/// new array map, which owns its references.
unsafe fn retained(entries: impl Iterator<Item = (*mut Value, *mut Value)>) -> Vec<(*mut Value, *mut Value)> {
    entries
        .map(|(k, v)| {
            unsafe { crate::value::clorus_retain(k) };
            unsafe { crate::value::clorus_retain(v) };
            (k, v)
        })
        .collect()
}

/// Persistent hash map. Every write returns a new map; existing maps are
/// never mutated. `assoc`/`get`/`count` are O(log32 n); `entries_iter`
/// walks the whole trie.
#[repr(C)]
pub struct ClorusHashMap {
    refcount: AtomicU64,
    count: u64,
    /// The trie, or null while the map is an array map.
    root: *mut MapNode,
    /// An array map's entries, in the order their keys were added; empty
    /// once the map is in the trie. Each key and value is retained.
    array: Vec<(*mut Value, *mut Value)>,
    /// Always in the trie, never an array map: a set's map, as Clojure's
    /// sets are hashed at every size.
    hashed: bool,
    /// Set for an instance of a record, a `deftype` or a `reify`: the map
    /// holds its fields; the type is not one of its entries.
    type_info: Option<Arc<TypeInfo>>,
    /// A sorted map's tree and order (`sorted-map`, and the map under a
    /// `sorted-set`); its entries are there, not in `root` or `array`.
    sorted: Option<Sorted>,
}

/// A sorted map's entries: a persistent search tree, ordered by `compare`
/// or a comparator (see crate::tree).
#[derive(Clone)]
struct Sorted {
    root: crate::tree::Link,
    order: Arc<crate::tree::Order>,
}

/// A declared field's type: a primitive field holds only numbers of its
/// type, as Clojure's primitive fields do; what is stored in it (by the
/// constructor, `map->R` or `assoc`) is converted as `long` or `double`
/// converts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Object,
    Long,
    Double,
}

impl TypeInfo {
    /// Where the field `key` (a keyword) is among the declared fields; None
    /// when it is not one. Keywords are interned, so this compares
    /// pointers.
    pub(crate) fn field_index(&self, key: *mut Value) -> Option<usize> {
        self.field_keywords().iter().position(|&k| k == key as usize)
    }

    /// Its fields' keywords, in declared order, interned once.
    pub(crate) fn field_keywords(&self) -> &[usize] {
        self.field_keys.get_or_init(|| self.fields.iter().map(|f| crate::keyword::intern_keyword(f) as usize).collect())
    }

    /// `val` as the field `key` holds it: converted, owned, when `key` is a
    /// primitive field; None when it is stored as it is.
    pub(crate) unsafe fn convert_field(&self, key: *mut Value, val: *mut Value) -> Result<Option<*mut Value>, *mut Value> {
        if key.is_null() || unsafe { crate::value::tag_of(key) } != crate::value::ValueTag::Keyword {
            return Ok(None);
        }
        let name = unsafe { (*key).as_keyword() };
        let Some(at) = self.fields.iter().position(|field| field == name) else {
            return Ok(None);
        };
        let converted = match self.field_types.get(at) {
            Some(FieldType::Long) => unsafe { crate::arithmetic::clorus_to_long(val) },
            Some(FieldType::Double) => unsafe { crate::arithmetic::clorus_to_double(val) },
            _ => return Ok(None),
        };
        if unsafe { crate::value::tag_of(converted) } == crate::value::ValueTag::Exception {
            return Err(converted);
        }
        Ok(Some(converted))
    }
}

/// What kind of user-defined type a typed map is an instance of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// `defrecord`: a map with a type.
    Record,
    /// `deftype`: an object with fields, not a map.
    Type,
    /// `reify`: an object whose methods are its own.
    Reify,
    /// An exception, of the class its name is: its message, data, cause
    /// and error kind kept as a map, but not a map.
    Exception,
}

/// The type of a typed map, shared by every map derived from it.
pub struct TypeInfo {
    /// Namespace-qualified name, as Clojure names the class: `user.Point`.
    pub name: String,
    pub kind: TypeKind,
    /// Declared fields, as keyword names.
    pub fields: Vec<String>,
    /// Each declared field's type, as hinted (`^double x`).
    pub field_types: Vec<FieldType>,
    /// `reify` only: method key -> function (a map Value, retained).
    pub methods: *mut Value,
    /// The function calling an instance runs, with the instance as its
    /// first argument (`IFn`'s `invoke`; retained), or null when instances
    /// are not callable.
    pub invoke: *mut Value,
    /// The host classes and interfaces it was declared to extend or
    /// implement (`(deftype T [] Sequential)`, `(proxy [Writer] [])`).
    pub declared: Vec<&'static str>,
    /// Its fields' keywords, interned when first asked for (see
    /// `field_index`).
    pub(crate) field_keys: std::sync::OnceLock<Vec<usize>>,
}

unsafe impl Send for TypeInfo {}
unsafe impl Sync for TypeInfo {}

impl Drop for TypeInfo {
    fn drop(&mut self) {
        // Answers remembered for this type must not be found by another
        // made at the same address.
        crate::dispatch_cache::invalidate();
        for owned in [self.methods, self.invoke] {
            if !owned.is_null() {
                unsafe { crate::value::clorus_release(owned) };
            }
        }
    }
}

impl ClorusHashMap {
    pub fn empty() -> *mut Self {
        Self::empty_typed(None)
    }

    /// An empty map of the given type (`None`: a plain map).
    pub fn empty_typed(type_info: Option<Arc<TypeInfo>>) -> *mut Self {
        Self::array_map(Vec::new(), type_info)
    }

    /// An array map of the key and value pairs in `items` (borrowed), in
    /// their order, made at once; or, when two keys are equal, the first
    /// key found again (borrowed), and no map. For no more than
    /// `ARRAY_MAP_LIMIT` pairs.
    pub(crate) unsafe fn array_map_of(items: &[*mut Value]) -> Result<*mut Self, *mut Value> {
        debug_assert!(items.len() / 2 <= ARRAY_MAP_LIMIT);
        let pairs: Vec<(*mut Value, *mut Value)> = items.as_chunks::<2>().0.iter().map(|&[key, val]| (key, val)).collect();
        for (i, (key, _)) in pairs.iter().enumerate() {
            if pairs[..i].iter().any(|(k, _)| *k == *key || unsafe { crate::value::clorus_equals(*k, *key) }) {
                return Err(*key);
            }
        }
        Ok(Self::array_map(unsafe { retained(pairs.into_iter()) }, None))
    }

    /// An empty map that is always hashed: the map under a set.
    pub(crate) fn empty_hashed() -> *mut Self {
        Self::trie_map(null_mut(), 0, None, true)
    }

    pub(crate) fn array_map(array: Vec<(*mut Value, *mut Value)>, type_info: Option<Arc<TypeInfo>>) -> *mut Self {
        Box::into_raw(Box::new(ClorusHashMap {
            refcount: AtomicU64::new(1),
            count: array.len() as u64,
            root: null_mut(),
            array,
            hashed: false,
            type_info,
            sorted: None,
        }))
    }

    fn sorted_map(root: crate::tree::Link, order: Arc<crate::tree::Order>, count: u64) -> *mut Self {
        Box::into_raw(Box::new(ClorusHashMap {
            refcount: AtomicU64::new(1),
            count,
            root: null_mut(),
            array: Vec::new(),
            hashed: false,
            type_info: None,
            sorted: Some(Sorted { root, order }),
        }))
    }

    /// An empty sorted map, ordered by the comparator `by` (borrowed), or
    /// by `compare` when it is nil.
    pub(crate) fn empty_sorted(by: *mut Value) -> *mut Self {
        Self::sorted_map(None, crate::tree::Order::new(by), 0)
    }

    /// An empty map like this one: sorted the same way, or plain.
    pub(crate) fn empty_like(&self) -> *mut Self {
        match &self.sorted {
            Some(sorted) => Self::sorted_map(None, sorted.order.clone(), 0),
            None if self.hashed => Self::empty_hashed(),
            None => Self::empty(),
        }
    }

    /// Whether this is a sorted map.
    pub(crate) fn is_sorted(&self) -> bool {
        self.sorted.is_some()
    }

    /// `a` and `b` ordered as this sorted map orders its keys; None for a
    /// map that is not sorted.
    pub(crate) fn sorted_compare(&self, a: *mut Value, b: *mut Value) -> Option<Result<i64, *mut Value>> {
        let sorted = self.sorted.as_ref()?;
        Some(unsafe { sorted.order.compare(a, b) })
    }

    /// A sorted map's entries, borrowed, in key order (`ascending`) or
    /// reverse; with `from`, only those from that key on, as Clojure's
    /// `seqFrom`. None for a map that is not sorted.
    pub(crate) fn sorted_entries(
        &self,
        ascending: bool,
        from: Option<*mut Value>,
    ) -> Option<Result<Vec<(*mut Value, *mut Value)>, *mut Value>> {
        let sorted = self.sorted.as_ref()?;
        let mut out = Vec::new();
        Some(match from {
            None => {
                crate::tree::entries(&sorted.root, ascending, &mut out);
                Ok(out)
            }
            Some(key) => unsafe { crate::tree::entries_from(&sorted.root, &sorted.order, key, ascending, &mut out) }.map(|()| out),
        })
    }

    fn trie_map(root: *mut MapNode, count: u64, type_info: Option<Arc<TypeInfo>>, hashed: bool) -> *mut Self {
        Box::into_raw(Box::new(ClorusHashMap {
            refcount: AtomicU64::new(1),
            count,
            root,
            array: Vec::new(),
            hashed,
            type_info,
            sorted: None,
        }))
    }

    pub(crate) fn is_array_map(&self) -> bool {
        self.root.is_null() && !self.hashed && self.sorted.is_none()
    }

    /// Where `key` is in an array map's entries.
    fn array_position(&self, key: *mut Value) -> Option<usize> {
        self.array.iter().position(|(k, _)| *k == key || unsafe { crate::value::clorus_equals(*k, key) })
    }

    /// The value of `key` when it is the key of the array entry at `at`, as a
    /// record's declared field is at its position; borrowed.
    pub(crate) fn entry_at(&self, at: usize, key: *mut Value) -> Option<*mut Value> {
        self.array.get(at).filter(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    pub fn type_info(&self) -> Option<&Arc<TypeInfo>> {
        self.type_info.as_ref()
    }

    /// Another reference to this map.
    pub fn retain(&self) {
        self.refcount.fetch_add(1, Ordering::Relaxed);
    }

    /// Return a new map with `key` associated to `val`. Does not modify
    /// `map` -- any other reference to it keeps seeing the old value. A
    /// sorted map raises when `key` does not order with its keys.
    pub(crate) unsafe fn assoc(map: *const Self, key: *mut Value, val: *mut Value) -> Result<*mut Self, *mut Value> {
        let map_ref = unsafe { &*map };
        let type_info = map_ref.type_info.clone();
        if let Some(sorted) = &map_ref.sorted {
            let (root, added) = unsafe { crate::tree::insert(&sorted.root, &sorted.order, key, val) }?;
            return Ok(Self::sorted_map(root, sorted.order.clone(), map_ref.count + u64::from(added)));
        }
        if let Some(converted) = type_info.as_ref().map(|info| unsafe { info.convert_field(key, val) }).transpose()?.flatten() {
            let assoced = unsafe { Self::assoc_hashed(map_ref, key, converted, type_info) };
            unsafe { crate::value::clorus_release(converted) };
            return Ok(assoced);
        }
        Ok(unsafe { Self::assoc_hashed(map_ref, key, val, type_info) })
    }

    /// `key` -> `val` put into `map` in place: a transient's `assoc!`.
    /// `map` must be the caller's alone (see `owned_only`).
    pub(crate) unsafe fn assoc_mut(map: *mut Self, key: *mut Value, val: *mut Value) {
        let map = unsafe { &mut *map };
        if map.is_array_map() {
            match map.array_position(key) {
                Some(i) => {
                    unsafe { crate::value::clorus_retain(val) };
                    unsafe { crate::value::clorus_release(map.array[i].1) };
                    map.array[i].1 = val;
                    return;
                }
                None if map.array.len() < ARRAY_MAP_LIMIT => {
                    unsafe { crate::value::clorus_retain(key) };
                    unsafe { crate::value::clorus_retain(val) };
                    map.array.push((key, val));
                    map.count += 1;
                    return;
                }
                // Past the limit: the entries move into a trie, with their
                // references, and the new one is put there below.
                None => {
                    let mut root = null_mut();
                    for (k, v) in std::mem::take(&mut map.array) {
                        let mut is_new = false;
                        root = unsafe { insert_mut(root, 0, crate::hash::clorus_hash(k), k, v, &mut is_new) };
                        unsafe { crate::value::clorus_release(k) };
                        unsafe { crate::value::clorus_release(v) };
                    }
                    map.root = root;
                }
            }
        }
        let mut is_new_key = false;
        map.root = unsafe { insert_mut(map.root, 0, crate::hash::clorus_hash(key), key, val, &mut is_new_key) };
        map.count += u64::from(is_new_key);
    }

    unsafe fn assoc_hashed(map_ref: &Self, key: *mut Value, val: *mut Value, type_info: Option<Arc<TypeInfo>>) -> *mut Self {
        if map_ref.is_array_map() {
            let at = map_ref.array_position(key);
            if at.is_some() || map_ref.array.len() < ARRAY_MAP_LIMIT {
                let mut array = unsafe { retained(map_ref.array.iter().copied()) };
                unsafe { crate::value::clorus_retain(val) };
                match at {
                    // The key keeps its place, and stays the key, as in
                    // Clojure; its old value is released.
                    Some(i) => {
                        unsafe { crate::value::clorus_release(array[i].1) };
                        array[i].1 = val;
                    }
                    None => {
                        unsafe { crate::value::clorus_retain(key) };
                        array.push((key, val));
                    }
                }
                return Self::array_map(array, type_info);
            }
            // Past the limit: the entries and the new one move into a trie.
            let mut root = null_mut();
            for (k, v) in map_ref.array.iter().copied().chain(std::iter::once((key, val))) {
                let mut is_new = false;
                let next = unsafe { insert(root, 0, crate::hash::clorus_hash(k), k, v, &mut is_new) };
                unsafe { release_node(root) };
                root = next;
            }
            return Self::trie_map(root, map_ref.count + 1, type_info, false);
        }
        let hash = unsafe { crate::hash::clorus_hash(key) };
        let mut is_new_key = false;
        let new_root = unsafe { insert(map_ref.root, 0, hash, key, val, &mut is_new_key) };
        let new_count = if is_new_key {
            map_ref.count + 1
        } else {
            map_ref.count
        };
        Self::trie_map(new_root, new_count, type_info, map_ref.hashed)
    }

    /// Return a new map without `key`, of the given type. Does not modify
    /// `map`. An array map stays one, keeping its order; a trie map copies
    /// only the path to the key.
    pub(crate) unsafe fn dissoc(map: *const Self, key: *mut Value, type_info: Option<Arc<TypeInfo>>) -> Result<*mut Self, *mut Value> {
        let map_ref = unsafe { &*map };
        if let Some(sorted) = &map_ref.sorted {
            let (root, removed) = unsafe { crate::tree::remove(&sorted.root, &sorted.order, key) }?;
            return Ok(Self::sorted_map(root, sorted.order.clone(), map_ref.count - u64::from(removed)));
        }
        Ok(unsafe { Self::dissoc_hashed(map_ref, key, type_info) })
    }

    unsafe fn dissoc_hashed(map_ref: &Self, key: *mut Value, type_info: Option<Arc<TypeInfo>>) -> *mut Self {
        if map_ref.is_array_map() {
            let at = map_ref.array_position(key);
            let kept = map_ref.array.iter().enumerate().filter(|(i, _)| Some(*i) != at);
            return Self::array_map(unsafe { retained(kept.map(|(_, e)| *e)) }, type_info);
        }
        let hashed = map_ref.hashed;
        match unsafe { remove(map_ref.root, 0, crate::hash::clorus_hash(key), key) } {
            None => {
                if !map_ref.root.is_null() {
                    unsafe { (*map_ref.root).refcount.fetch_add(1, Ordering::Relaxed) };
                }
                Self::trie_map(map_ref.root, map_ref.count, type_info, hashed)
            }
            Some(Child::Node(root)) => Self::trie_map(root, map_ref.count - 1, type_info, hashed),
            Some(Child::Empty) if hashed => Self::trie_map(null_mut(), 0, type_info, true),
            Some(Child::Empty) => Self::array_map(Vec::new(), type_info),
            // One entry left: it is the whole map. A hashed map keeps it in
            // a root node, at its slot.
            Some(Child::Entry(k, v)) if hashed => {
                let root = MapNode::new();
                unsafe { (*root).children[level_index(crate::hash::clorus_hash(k), 0)] = Child::Entry(k, v) };
                Self::trie_map(root, 1, type_info, true)
            }
            Some(Child::Entry(k, v)) => Self::array_map(vec![(k, v)], type_info),
            Some(Child::Collision(bucket)) => {
                // A bucket never reaches the root: it lives at the last
                // level, under nodes that keep it there.
                unsafe { release_collision(bucket) };
                unreachable!("a collision bucket collapsed to the root")
            }
        }
    }

    /// Get a value by key, returns nil if not found. Retains the returned
    /// value before returning it; the caller releases it when done. A
    /// sorted map returns the exception for a key that does not order with
    /// its keys, as Clojure's raises.
    pub fn get(&self, key: *mut Value) -> *mut Value {
        match self.lookup(key) {
            Ok(Some(v)) => {
                unsafe { crate::value::clorus_retain(v) };
                v
            }
            Ok(None) => Value::nil(),
            Err(e) => e,
        }
    }

    /// The value for `key`, borrowed; for a sorted map, the exception when
    /// `key` does not order with its keys.
    pub(crate) fn lookup(&self, key: *mut Value) -> Result<Option<*mut Value>, *mut Value> {
        if let Some(sorted) = &self.sorted {
            return unsafe { crate::tree::get(&sorted.root, &sorted.order, key) }.map(|n| n.map(|n| n.val));
        }
        if self.is_array_map() {
            return Ok(self.array_position(key).map(|i| self.array[i].1));
        }
        Ok(unsafe { lookup(self.root, 0, crate::hash::clorus_hash(key), key) })
    }

    /// Get a value by key without retaining (internal use). A key that does
    /// not order with a sorted map's keys is not in it.
    pub fn get_entry(&self, key: *mut Value) -> Option<*mut Value> {
        match self.lookup(key) {
            Ok(found) => found,
            Err(e) => {
                unsafe { crate::value::clorus_release(e) };
                None
            }
        }
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    /// All (key, value) pairs in the map: an array map's in the order their
    /// keys were added, a trie map's in hash order, except that a record
    /// lists its declared fields first, in order, as Clojure's do. Pointers
    /// are borrowed (not retained).
    pub fn entries_iter(&self) -> Vec<(*mut Value, *mut Value)> {
        if let Some(sorted) = &self.sorted {
            let mut out = Vec::with_capacity(self.count as usize);
            crate::tree::entries(&sorted.root, true, &mut out);
            return out;
        }
        if self.is_array_map() {
            return self.array.clone();
        }
        let mut out = Vec::with_capacity(self.count as usize);
        unsafe {
            collect_node(self.root, &mut out);
        }
        if let Some(info) = self.type_info.as_ref().filter(|t| t.kind == TypeKind::Record) {
            let field_at = |k: *mut Value| unsafe {
                (crate::value::tag_of(k) == crate::value::ValueTag::Keyword)
                    .then(|| info.fields.iter().position(|f| f == (*k).as_keyword()))
                    .flatten()
            };
            // Stable: the other keys keep their order, after the fields.
            out.sort_by_key(|(k, _)| field_at(*k).unwrap_or(usize::MAX));
        }
        out
    }
}

/// Release a hash map: decrement its refcount and, once it reaches zero,
/// release the trie and free the map itself.
pub(crate) unsafe fn release_map(map: *mut ClorusHashMap) {
    if map.is_null() {
        return;
    }
    if crate::value::last_reference(unsafe { &(*map).refcount }) {
        unsafe { release_node((*map).root) };
        for &(k, v) in unsafe { (*map).array.iter() } {
            unsafe { crate::value::clorus_release(k) };
            unsafe { crate::value::clorus_release(v) };
        }
        drop(unsafe { Box::from_raw(map) });
    }
}

// FFI functions for LLVM

#[no_mangle]
pub extern "C" fn clorus_map_empty() -> *mut Value {
    let map = ClorusHashMap::empty();
    Value::from_ptr(crate::value::ValueTag::HashMap, map as *mut u8)
}

/// # Safety
///
/// `map_val`, `key` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_assoc(
    map_val: *mut Value,
    key: *mut Value,
    val: *mut Value,
) -> *mut Value {
    if unsafe { crate::record::is_record(map_val) } {
        return unsafe { crate::record::assoc(map_val, key, val) }.unwrap_or_else(|e| e);
    }
    let target_map = if map_val.is_null()
        || unsafe { crate::value::header_of(map_val) }.tag() != crate::value::ValueTag::HashMap
        || unsafe { (*map_val).as_ptr() }.is_null()
    {
        clorus_map_empty()
    } else {
        unsafe { crate::value::clorus_retain(map_val) };
        map_val
    };
    let map_ptr = unsafe { (*target_map).as_ptr() } as *mut ClorusHashMap;
    if map_ptr.is_null() {
        return target_map;
    }
    if key.is_null() {
        return target_map;
    }
    let value_to_store = if val.is_null() { Value::nil() } else { val };

    let new_map = unsafe { ClorusHashMap::assoc(map_ptr, key, value_to_store) };
    unsafe { crate::value::clorus_release(target_map) };
    match new_map {
        Ok(map) => Value::from_ptr(crate::value::ValueTag::HashMap, map as *mut u8),
        Err(e) => e,
    }
}

/// # Safety
///
/// `map_val` and `key` are live values (`map_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_get(map_val: *mut Value, key: *mut Value) -> *mut Value {
    if map_val.is_null() {
        return Value::nil();
    }

    if unsafe { crate::record::is_record(map_val) } {
        return match unsafe { crate::record::get(map_val, key) } {
            Ok(found) => found.unwrap_or_else(Value::nil),
            Err(e) => e,
        };
    }
    unsafe {
        if crate::value::header_of(map_val).tag() != crate::value::ValueTag::HashMap {
            return Value::nil();
        }
        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;
        if map_ptr.is_null() {
            return Value::nil();
        }
        (*map_ptr).get(key)
    }
}

/// # Safety
///
/// `map_val` is a live value (`map_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_count(map_val: *mut Value) -> u64 {
    if map_val.is_null() {
        return 0;
    }

    if unsafe { crate::record::is_record(map_val) } {
        return unsafe { crate::interfaces::count(map_val) }.unwrap_or(0) as u64;
    }
    unsafe {
        if crate::value::header_of(map_val).tag() != crate::value::ValueTag::HashMap {
            return 0;
        }
        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;
        if map_ptr.is_null() {
            return 0;
        }
        (*map_ptr).count()
    }
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{
    Associative, ContainsKey, Counted, ILookup, IPersistentCollection, Raises, Seqable, ValueType,
};

/// Whether the map value `val` is a deftype or reify object: fields kept as
/// a map, but not a map.
pub(crate) unsafe fn is_object(val: *mut Value) -> bool {
    (unsafe { (*((*val).as_ptr() as *const ClorusHashMap)).type_info() }).is_some_and(|t| t.kind != TypeKind::Record)
}

/// A map: hash, array, sorted, or a record (a map with a type).
pub(crate) struct MapType;
pub(crate) static MAP: MapType = MapType;

impl crate::interfaces::IObj for MapType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        let map = unsafe { (*this).as_ptr() } as *mut ClorusHashMap;
        unsafe { (*map).retain() };
        Ok(Value::from_ptr(crate::value::ValueTag::HashMap, map as *mut u8))
    }
}

unsafe fn map_of<'a>(this: *mut Value) -> &'a ClorusHashMap {
    unsafe { &*((*this).as_ptr() as *const ClorusHashMap) }
}

/// The hash map or hash set `v` holds, when nothing else holds `v` or it:
/// one a transient may change in place. Not a sorted map, nor a record's
/// or type's fields, which transients do not edit in place.
pub(crate) unsafe fn owned_only(v: *mut Value) -> Option<*mut ClorusHashMap> {
    if v.is_null()
        || !unsafe { matches!(crate::value::tag_of(v), crate::value::ValueTag::HashMap | crate::value::ValueTag::HashSet) }
        || !unsafe { crate::value::header_of(v) }.is_unique()
    {
        return None;
    }
    let map = unsafe { (*v).as_ptr() } as *mut ClorusHashMap;
    let editable = unsafe { (*map).refcount.load(Ordering::Acquire) } == 1 && unsafe { (*map).sorted.is_none() } && unsafe { (*map).type_info.is_none() };
    editable.then_some(map)
}

/// `map` (a map value) with `key` mapped to `val`, owned.
unsafe fn assoc_value(map: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
    let assoced = unsafe { ClorusHashMap::assoc(map_of(map), key, if val.is_null() { Value::nil() } else { val }) }?;
    Ok(Value::from_ptr(crate::value::ValueTag::HashMap, assoced as *mut u8))
}

impl ValueType for MapType {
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
    fn associative(&self) -> Option<&dyn Associative> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
}

impl Seqable for MapType {
    /// A seq of its entries, each a map entry `[k v]`.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let entries = unsafe { map_of(this) }.entries_iter();
        let items: Vec<*mut Value> = entries.iter().map(|&(k, v)| unsafe { crate::collections::map_entry(k, v) }).collect();
        let seq = unsafe { crate::interfaces::list_seq(&items) };
        crate::value::release_all(items);
        Ok(seq)
    }
}

impl Counted for MapType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { map_of(this) }.count() as i64)
    }
}

impl ILookup for MapType {
    /// A sorted map raises for a key that does not order with its keys.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(unsafe { map_of(this) }.lookup(key)?.map(|v| unsafe { crate::interfaces::retained(v) }))
    }
}

impl ContainsKey for MapType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        Ok(unsafe { map_of(this) }.lookup(key)?.is_some())
    }
}

impl Associative for MapType {
    unsafe fn assoc(&self, this: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
        unsafe { assoc_value(this, key, val) }
    }
}

impl IPersistentCollection for MapType {
    /// As Clojure's: a map entry or a pair vector is added; nil adds
    /// nothing; anything else is a collection of map entries (a map, say),
    /// each added.
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        if unsafe { crate::interfaces::is_nil(item) } {
            return Ok(unsafe { crate::interfaces::retained(this) });
        }
        if unsafe { crate::value::tag_of(item) } == crate::value::ValueTag::Vector {
            if unsafe { crate::vector::clorus_vector_count(item) } != 2 {
                return Err(crate::error::raise(crate::error::Kind::IllegalArgument, "Vector arg to map conj must be a pair"));
            }
            let k = unsafe { crate::vector::clorus_vector_nth(item, 0) };
            let v = unsafe { crate::vector::clorus_vector_nth(item, 1) };
            let result = unsafe { assoc_value(this, k, v) };
            unsafe { crate::value::clorus_release(k) };
            unsafe { crate::value::clorus_release(v) };
            return result;
        }
        let mut result = unsafe { crate::interfaces::retained(this) };
        let mut s = unsafe { crate::interfaces::seq(item) }.inspect_err(|_| unsafe { crate::value::clorus_release(result) })?;
        while !unsafe { crate::interfaces::is_nil(s) } {
            let entry = unsafe { crate::interfaces::first(s) };
            let step = entry.and_then(|entry| {
                let added = if !entry.is_null() && unsafe { crate::value::header_of(entry) }.is_map_entry() {
                    let k = unsafe { crate::vector::clorus_vector_nth(entry, 0) };
                    let v = unsafe { crate::vector::clorus_vector_nth(entry, 1) };
                    let added = unsafe { assoc_value(result, k, v) };
                    unsafe { crate::value::clorus_release(k) };
                    unsafe { crate::value::clorus_release(v) };
                    added
                } else {
                    Err(crate::protocols::cast_error(entry, "java.util.Map$Entry"))
                };
                unsafe { crate::value::clorus_release(entry) };
                added
            });
            let next = step.and_then(|added| {
                unsafe { crate::value::clorus_release(result) };
                result = added;
                unsafe { crate::interfaces::next(s) }
            });
            unsafe { crate::value::clorus_release(s) };
            match next {
                Ok(n) => s = n,
                Err(e) => {
                    unsafe { crate::value::clorus_release(result) };
                    return Err(e);
                }
            }
        }
        unsafe { crate::value::clorus_release(s) };
        Ok(result)
    }
    /// Sorted the same way, as Clojure's `empty` keeps a comparator. A
    /// record has no empty one, as in Clojure.
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value> {
        let map = unsafe { map_of(this) };
        if let Some(info) = map.type_info() {
            return Err(crate::error::raise(crate::error::Kind::Unsupported, &format!("Can't create empty: {}", info.name)));
        }
        Ok(Value::from_ptr(crate::value::ValueTag::HashMap, map.empty_like() as *mut u8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_map() {
        let map_val = clorus_map_empty();
        unsafe {
            assert_eq!(crate::value::header_of(map_val).tag(), crate::value::ValueTag::HashMap);
        }
        unsafe { crate::value::clorus_release(map_val) };
    }

    #[test]
    fn test_map_assoc_get() {
        let map = clorus_map_empty();
        let key = Value::double(42.0);
        let val = Value::string("hello");

        let map2 = unsafe { clorus_map_assoc(map, key, val) };
        let result = unsafe { clorus_map_get(map2, key) };

        unsafe {
            assert_eq!((*result).as_string(), "hello");
            crate::value::clorus_release(result);
            crate::value::clorus_release(map2);
            crate::value::clorus_release(map);
            crate::value::clorus_release(key);
            crate::value::clorus_release(val);
        }
    }

    #[test]
    fn test_assoc_does_not_mutate_original() {
        // The whole point of "persistent": assoc on map1 must not be
        // visible through map1 itself.
        let map1 = clorus_map_empty();
        let key = Value::double(1.0);
        let val_a = Value::string("a");
        let val_b = Value::string("b");

        let map1 = unsafe { clorus_map_assoc(map1, key, val_a) };
        let map2 = unsafe { clorus_map_assoc(map1, key, val_b) };

        {
            let from_map1 = unsafe { clorus_map_get(map1, key) };
            unsafe { assert_eq!((*from_map1).as_string(), "a"); }

            let from_map2 = unsafe { clorus_map_get(map2, key) };
            unsafe { assert_eq!((*from_map2).as_string(), "b"); }

            unsafe { assert_eq!(clorus_map_count(map1), 1); }
            unsafe { assert_eq!(clorus_map_count(map2), 1); }

            unsafe { crate::value::clorus_release(from_map1) };
            unsafe { crate::value::clorus_release(from_map2) };
            unsafe { crate::value::clorus_release(map1) };
            unsafe { crate::value::clorus_release(map2) };
            unsafe { crate::value::clorus_release(key) };
            unsafe { crate::value::clorus_release(val_a) };
            unsafe { crate::value::clorus_release(val_b) };
        }
    }

    #[test]
    fn test_assoc_many_keys_and_lookup() {
        let mut map = clorus_map_empty();
        let mut keys = Vec::new();
        let mut vals = Vec::new();

        for i in 0..200i64 {
            let k = Value::long(i);
            let v = Value::long(i * 10);
            let new_map = unsafe { clorus_map_assoc(map, k, v) };
            unsafe { crate::value::clorus_release(map) };
            map = new_map;
            keys.push(k);
            vals.push(v);
        }

        {
            unsafe { assert_eq!(clorus_map_count(map), 200); }
            for i in 0..200i64 {
                let result = unsafe { clorus_map_get(map, keys[i as usize]) };
                unsafe { assert_eq!(crate::value::long_of(result), i * 10); }
                unsafe { crate::value::clorus_release(result) };
            }

            unsafe { crate::value::clorus_release(map) };
            for k in keys {
                unsafe { crate::value::clorus_release(k) };
            }
            for v in vals {
                unsafe { crate::value::clorus_release(v) };
            }
        }
    }

    #[test]
    fn test_update_existing_key_keeps_count() {
        let map = clorus_map_empty();
        let key = Value::string("k");
        let val1 = Value::long(1);
        let val2 = Value::long(2);

        let map1 = unsafe { clorus_map_assoc(map, key, val1) };
        let map2 = unsafe { clorus_map_assoc(map1, key, val2) };

        {
            unsafe { assert_eq!(clorus_map_count(map2), 1); }
            let result = unsafe { clorus_map_get(map2, key) };
            unsafe { assert_eq!(crate::value::long_of(result), 2); }
            unsafe { crate::value::clorus_release(result) };

            unsafe { crate::value::clorus_release(map) };
            unsafe { crate::value::clorus_release(map1) };
            unsafe { crate::value::clorus_release(map2) };
            unsafe { crate::value::clorus_release(key) };
            unsafe { crate::value::clorus_release(val1) };
            unsafe { crate::value::clorus_release(val2) };
        }
    }

    fn build(keys: &[i64]) -> *mut Value {
        let mut map = clorus_map_empty();
        for &k in keys {
            let (key, val) = (Value::long(k), Value::long(k * 10));
            let next = unsafe { clorus_map_assoc(map, key, val) };
            for v in [map, key, val] {
                unsafe { crate::value::clorus_release(v) };
            }
            map = next;
        }
        map
    }

    unsafe fn keys_of(map: *mut Value) -> Vec<i64> {
        let ptr = unsafe { (*map).as_ptr() } as *mut ClorusHashMap;
        (unsafe { (*ptr).entries_iter() }).iter().map(|(k, _)| unsafe { crate::value::long_of(*k) }).collect()
    }

    unsafe fn dissoc(map: *mut Value, key: i64) -> *mut Value {
        let key = Value::long(key);
        let next = unsafe { crate::collections::map_ops::clorus_map_dissoc(map, key) };
        unsafe { crate::value::clorus_release(key) };
        next
    }

    #[test]
    fn small_maps_keep_insertion_order() {
        let map = build(&[5, 3, 9, 1, 7, 2, 8, 4]);
        {
            unsafe { assert_eq!(keys_of(map), vec![5, 3, 9, 1, 7, 2, 8, 4]); }
            // Replacing a value keeps the key's place.
            let (key, val) = (Value::long(9), Value::long(0));
            let replaced = unsafe { clorus_map_assoc(map, key, val) };
            unsafe { assert_eq!(keys_of(replaced), vec![5, 3, 9, 1, 7, 2, 8, 4]); }
            unsafe { assert_eq!(clorus_map_count(replaced), 8); }
            for v in [map, replaced, key, val] {
                unsafe { crate::value::clorus_release(v) };
            }
        }
    }

    #[test]
    fn a_ninth_key_moves_the_map_into_the_trie() {
        let map = build(&(0..9).collect::<Vec<_>>());
        {
            let ptr = unsafe { (*map).as_ptr() } as *mut ClorusHashMap;
            unsafe { assert!(!(*ptr).is_array_map()); }
            unsafe { assert_eq!(clorus_map_count(map), 9); }
            for k in 0..9 {
                let key = Value::long(k);
                let got = unsafe { clorus_map_get(map, key) };
                unsafe { assert_eq!(crate::value::long_of(got), k * 10); }
                unsafe { crate::value::clorus_release(got) };
                unsafe { crate::value::clorus_release(key) };
            }
            unsafe { crate::value::clorus_release(map) };
        }
    }

    #[test]
    fn dissoc_is_persistent_in_both_modes() {
        // Array map: order kept, the original unchanged.
        let small = build(&[4, 2, 6]);
        let without = unsafe { dissoc(small, 2) };
        unsafe { assert_eq!(keys_of(without), vec![4, 6]); }
        unsafe { assert_eq!(keys_of(small), vec![4, 2, 6]); }
        let absent = unsafe { dissoc(small, 99) };
        unsafe { assert_eq!(keys_of(absent), vec![4, 2, 6]); }
        for v in [small, without, absent] {
            unsafe { crate::value::clorus_release(v) };
        }

        // Trie map: every key removed one by one, each version intact.
        let n = 300;
        let mut versions = vec![build(&(0..n).collect::<Vec<_>>())];
        for k in 0..n {
            let next = unsafe { dissoc(*versions.last().unwrap(), k) };
            unsafe { assert_eq!(clorus_map_count(next), (n - k - 1) as u64); }
            versions.push(next);
        }
        for (removed, map) in versions.iter().enumerate() {
            let mut keys = unsafe { keys_of(*map) };
            keys.sort();
            assert_eq!(keys, (removed as i64..n).collect::<Vec<_>>());
        }
        let absent = unsafe { dissoc(versions[0], -1) };
        unsafe { assert_eq!(clorus_map_count(absent), n as u64); }
        unsafe { crate::value::clorus_release(absent) };
        for map in versions {
            unsafe { crate::value::clorus_release(map) };
        }
    }

    #[test]
    fn dissoc_from_a_collision_bucket() {
        // Keys that collide at every trie level: drive `remove` through a
        // bucket directly.
        let (k1, v1, k2, v2) = (Value::long(1), Value::long(10), Value::long(2), Value::long(20));
        let bucket = CollisionNode::new(7, unsafe { retained([(k1, v1), (k2, v2)].into_iter()) });
        let mut node = MapNode::new();
        unsafe { (*node).children[0] = Child::Collision(bucket) };
        for _ in 0..MAX_LEVELS {
            let parent = MapNode::new();
            unsafe { (*parent).children[0] = Child::Node(node) };
            node = parent;
        }
        // The one entry left in the bucket moves up to the root's parent:
        // every node on the way held nothing else.
        let Some(Child::Entry(k, v)) = (unsafe { remove(node, 0, 0, k1) }) else { panic!("removal") };
        unsafe { assert_eq!((crate::value::long_of(k), crate::value::long_of(v)), (2, 20)); }
        unsafe { release_child(Child::Entry(k, v)) };
        let absent = Value::long(3);
        unsafe { assert!(remove(node, 0, 0, absent).is_none()); }
        unsafe { crate::value::clorus_release(absent) };
        unsafe { release_node(node) };
        for v in [k1, v1, k2, v2] {
            unsafe { crate::value::clorus_release(v) };
        }
    }
}
