//! Clojure's collection interfaces, as Rust traits, and the operations of
//! `clojure.core` written once on them, as Clojure's `RT` writes them.
//!
//! Each kind of value has one type object (`ValueType`) saying which
//! interfaces it implements: a vector is `Seqable`, `Counted`, `Indexed`,
//! `ILookup`, `Associative`, `ContainsKey` and an `IPersistentCollection`;
//! a string is `Seqable`, `Counted`, `Indexed`, `ILookup` and
//! `ContainsKey`; a number is none of them. `type_of` is the one place a
//! value's tag is switched on. An operation asks for the interface it
//! needs and raises Clojure's error when the value lacks it, so adding a
//! kind of value, or changing how one behaves, is a change to its
//! implementations alone.
//!
//! Every method borrows the values it is given (`this` is the value whose
//! type implements it) and returns owned values; `Err` is the exception
//! raised.

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// An exception value, raised.
pub(crate) type Raised = *mut Value;

/// A result, or the exception raised computing it.
pub(crate) type Raises<T> = std::result::Result<T, Raised>;

/// Can make a seq of itself: `(seq x)`.
pub(crate) trait Seqable {
    /// A seq of `this`'s items, or nil when it has none.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value>;
}

/// A seq: what `seq` returns for something with items.
pub(crate) trait ISeq {
    /// The first item.
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value>;
    /// The items after the first, a seq or the empty list; never nil.
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value>;
}

/// Knows its count without walking its items.
pub(crate) trait Counted {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64>;
}

/// Has items by index: `(nth x i)`.
pub(crate) trait Indexed {
    /// The item at `index` (any index, negative too), or None when there is
    /// none.
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>>;
    /// `(nth this index not-found)`, owned.
    unsafe fn nth_or(&self, this: *mut Value, index: i64, not_found: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { self.nth(this, index) }?.unwrap_or_else(|| unsafe { retained(not_found) }))
    }
}

/// Has values by key: `(get x k)`.
pub(crate) trait ILookup {
    /// The value at `key`, or None when there is none.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>>;
    /// `(get this key not-found)`, owned.
    unsafe fn val_at_or(&self, this: *mut Value, key: *mut Value, not_found: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { self.val_at(this, key) }?.unwrap_or_else(|| unsafe { retained(not_found) }))
    }
}

/// Says whether it has a key: `(contains? x k)`.
pub(crate) trait ContainsKey {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool>;
}

/// Makes a copy with a key's value replaced: `(assoc x k v)`.
pub(crate) trait Associative {
    unsafe fn assoc(&self, this: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value>;
}

/// A persistent collection: `(conj x item)` and `(empty x)`.
pub(crate) trait IPersistentCollection {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value>;
    /// An empty collection of the same kind.
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value>;
}

/// A seq that hands out its items a chunk at a time, as Clojure's
/// `IChunkedSeq`: `chunk-first`, `chunk-rest` and `chunk-next`.
pub(crate) trait IChunkedSeq {
    /// The first chunk, owned.
    unsafe fn chunked_first(&self, this: *mut Value) -> Raises<*mut Value>;
    /// What follows the first chunk, owned and not realized (`chunk-rest`):
    /// a seq, a lazy seq, or `()`.
    unsafe fn chunked_more(&self, this: *mut Value) -> Raises<*mut Value>;
    /// The seq after the first chunk, owned, or nil (`chunk-next`).
    unsafe fn chunked_next(&self, this: *mut Value) -> Raises<*mut Value> {
        let more = unsafe { self.chunked_more(this) }?;
        let next = unsafe { seq(more) };
        unsafe { clorus_release(more) };
        next
    }
}

/// Clojure's `IPending`: a value that may not have computed what it holds
/// yet, as `realized?` asks.
pub(crate) trait IPending {
    unsafe fn is_realized(&self, this: *mut Value) -> bool;
}

/// Clojure's `IDrop`: a collection that drops its first items at once,
/// without walking them, as `drop` asks of it.
pub(crate) trait IDrop {
    /// The seq of `this`'s items after the first `n` (at least 1), owned,
    /// or nil when there are none.
    unsafe fn drop(&self, this: *mut Value, n: u64) -> Raises<*mut Value>;
}

/// The interfaces a kind of value implements. Each method answers for
/// one interface; the defaults say "not implemented".
/// Clojure's `IObj`: a value that takes metadata. `with-meta` gives a new
/// value, equal to `this` and sharing its contents, its own metadata;
/// `this` keeps its own.
pub(crate) trait IObj {
    /// A new value equal to `this`, sharing its contents, with no metadata.
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value>;
}

/// Reduces itself without making a seq, as Clojure's `IReduceInit`:
/// `(reduce f init this)`. `f` and `init` are borrowed; the result is
/// owned. It stops at the first accumulator `reduced` says is a reduced
/// value, and returns that value as it is, for `reduce` to unwrap.
pub(crate) trait IReduceInit {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool)
        -> Raises<*mut Value>;
}

pub(crate) trait ValueType: Sync {
    fn seqable(&self) -> Option<&dyn Seqable> {
        None
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        None
    }
    fn counted(&self) -> Option<&dyn Counted> {
        None
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        None
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        None
    }
    fn contains(&self) -> Option<&dyn ContainsKey> {
        None
    }
    fn associative(&self) -> Option<&dyn Associative> {
        None
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        None
    }
    fn iobj(&self) -> Option<&dyn IObj> {
        None
    }
    fn reducible(&self) -> Option<&dyn IReduceInit> {
        None
    }
    fn chunked(&self) -> Option<&dyn IChunkedSeq> {
        None
    }
    fn idrop(&self) -> Option<&dyn IDrop> {
        None
    }
    fn pending(&self) -> Option<&dyn IPending> {
        None
    }
    /// Clojure's `Sequential` marker: its items have an order that `nth`
    /// can walk and `=` compares.
    fn sequential(&self) -> bool {
        false
    }
}

/// A kind of value that implements none of the interfaces.
struct Opaque;
impl ValueType for Opaque {}

/// The type object of `val`'s kind: the one switch on a value's tag.
pub(crate) unsafe fn type_of(val: *mut Value) -> &'static dyn ValueType {
    if val.is_null() {
        return &crate::list::NIL;
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Nil => &crate::list::NIL,
        ValueTag::List => &crate::list::LIST,
        ValueTag::Vector => &crate::vector::VECTOR,
        ValueTag::VectorSeq => &crate::vector_seq::VECTOR_SEQ,
        ValueTag::Range => &crate::range::RANGE,
        ValueTag::Chunk => &crate::chunk::CHUNK,
        ValueTag::ChunkBuffer => &crate::chunk::CHUNK_BUFFER,
        ValueTag::ChunkedCons => &crate::chunk::CHUNKED_CONS,
        ValueTag::NativeSeq => (unsafe { crate::native_seq::kind_of(val) }).ty,
        // A deftype or reify object is a map inside, but not a collection:
        // its type implements the interfaces it has methods for.
        ValueTag::HashMap if unsafe { crate::map::is_object(val) } => (unsafe { crate::protocols::type_info(val) }).expect("an object's type"),
        ValueTag::HashMap => &crate::map::MAP,
        ValueTag::Record => &crate::record::RECORD,
        ValueTag::HashSet => &crate::set::SET,
        ValueTag::String => &crate::string::STRING,
        ValueTag::LazySeq => &crate::lazy_seq::LAZY_SEQ,
        ValueTag::SeqNode => &crate::seq_node::SEQ_NODE,
        ValueTag::Transient => &crate::transient::TRANSIENT,
        ValueTag::Array => &crate::array::ARRAY,
        ValueTag::Symbol => &crate::symbol::SYMBOL,
        ValueTag::Function | ValueTag::MultiArityFunction => &crate::function::FUNCTION,
        ValueTag::Host => (unsafe { crate::bridge::value_type(val) })
            .or_else(|| unsafe { crate::buffer::value_type(val) })
            .unwrap_or(&Opaque),
        ValueTag::Deferred => &crate::deferred::DEFERRED,
        _ => &Opaque,
    }
}

/// Whether `val` is nil (or the null that stands for it).
pub(crate) unsafe fn is_nil(val: *mut Value) -> bool {
    val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil
}


fn error(kind: crate::error::Kind, message: String) -> Raised {
    crate::error::raise(kind, &message)
}

/// Clojure's error for `nth` of `x`, which has no items by index.
pub(crate) unsafe fn nth_not_supported(x: *mut Value) -> Raised {
    error(crate::error::Kind::Unsupported, format!("nth is not supported on {}", crate::error::described(x)))
}

/// `(seq x)`: nil, or a seq of `x`'s items.
pub(crate) unsafe fn seq(x: *mut Value) -> Raises<*mut Value> {
    match unsafe { type_of(x) }.seqable() {
        Some(s) => unsafe { s.seq(x) },
        None => Err(error(crate::error::Kind::IllegalArgument, format!("can't make a seq of {}", crate::error::described(x)))),
    }
}

/// The first item of the seq `s` (non-nil, as `seq` returns it).
unsafe fn seq_first(s: *mut Value) -> Raises<*mut Value> {
    unsafe { type_of(s).iseq().expect("seq returns a seq").first(s) }
}

/// The items after the first of the seq `s`; never nil.
unsafe fn seq_more(s: *mut Value) -> Raises<*mut Value> {
    unsafe { type_of(s).iseq().expect("seq returns a seq").more(s) }
}

/// The seq after the seq `s`, which it takes (releases): nil at the end.
unsafe fn step(s: *mut Value) -> Raises<*mut Value> {
    let more = unsafe { seq_more(s) };
    unsafe { clorus_release(s) };
    let more = more?;
    let next = unsafe { seq(more) };
    unsafe { clorus_release(more) };
    next
}

/// `(first x)`.
pub(crate) unsafe fn first(x: *mut Value) -> Raises<*mut Value> {
    let s = unsafe { seq(x) }?;
    if unsafe { is_nil(s) } {
        return Ok(s);
    }
    let item = unsafe { seq_first(s) };
    unsafe { clorus_release(s) };
    item
}

/// `(rest x)`: the items after the first; the empty list when none.
pub(crate) unsafe fn rest(x: *mut Value) -> Raises<*mut Value> {
    let s = unsafe { seq(x) }?;
    if unsafe { is_nil(s) } {
        unsafe { clorus_release(s) };
        return Ok(crate::list::clorus_list_empty());
    }
    let more = unsafe { seq_more(s) };
    unsafe { clorus_release(s) };
    more
}

/// `(next x)`: the items after the first, or nil when none.
pub(crate) unsafe fn next(x: *mut Value) -> Raises<*mut Value> {
    let more = unsafe { rest(x) }?;
    let s = unsafe { seq(more) };
    unsafe { clorus_release(more) };
    s
}

/// `(count x)`: O(1) for counted collections; a seq is walked, counting
/// the counted suffix it reaches at once.
pub(crate) unsafe fn count(x: *mut Value) -> Raises<i64> {
    if unsafe { is_nil(x) } {
        return Ok(0);
    }
    if let Some(c) = unsafe { type_of(x) }.counted() {
        return unsafe { c.count(x) };
    }
    if unsafe { type_of(x) }.seqable().is_none() {
        return Err(error(crate::error::Kind::Unsupported, format!("count is not supported on {}", crate::error::described(x))));
    }
    let mut n = 0_i64;
    let mut s = unsafe { seq(x) }?;
    loop {
        if unsafe { is_nil(s) } {
            unsafe { clorus_release(s) };
            return Ok(n);
        }
        if let Some(c) = unsafe { type_of(s) }.counted() {
            let rest = unsafe { c.count(s) };
            unsafe { clorus_release(s) };
            return Ok(n + rest?);
        }
        // A chunked seq is counted a chunk at a time.
        if let Some(c) = unsafe { type_of(s) }.chunked() {
            let chunk = unsafe { c.chunked_first(s) }.and_then(|chunk| {
                let size = unsafe { count(chunk) };
                unsafe { clorus_release(chunk) };
                size
            });
            let next = chunk.and_then(|size| {
                n += size;
                unsafe { c.chunked_next(s) }
            });
            unsafe { clorus_release(s) };
            s = next?;
            continue;
        }
        n += 1;
        s = unsafe { step(s) }?;
    }
}

/// `(nth x index)` without its not-found: the item, or None when there is
/// none (past the end, a negative index, or nil). Raises for a value `nth`
/// does not take.
pub(crate) unsafe fn nth(x: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
    if unsafe { is_nil(x) } {
        return Ok(None);
    }
    if let Some(i) = unsafe { type_of(x) }.indexed() {
        return unsafe { i.nth(x, index) };
    }
    if !unsafe { type_of(x) }.sequential() {
        return Err(unsafe { nth_not_supported(x) });
    }
    if index < 0 {
        return Ok(None);
    }
    let mut s = unsafe { seq(x) }?;
    let mut position = 0;
    loop {
        if unsafe { is_nil(s) } {
            unsafe { clorus_release(s) };
            return Ok(None);
        }
        if position == index {
            let item = unsafe { seq_first(s) };
            unsafe { clorus_release(s) };
            return item.map(Some);
        }
        if let Some(i) = unsafe { type_of(s) }.indexed() {
            let item = unsafe { i.nth(s, index - position) };
            unsafe { clorus_release(s) };
            return item;
        }
        s = unsafe { step(s) }?;
        position += 1;
    }
}

/// `(nth x index not-found)`, owned: the item, or `not-found` when there
/// is none.
pub(crate) unsafe fn nth_or(x: *mut Value, index: i64, not_found: *mut Value) -> Raises<*mut Value> {
    match unsafe { type_of(x) }.indexed() {
        Some(i) if !unsafe { is_nil(x) } => unsafe { i.nth_or(x, index, not_found) },
        _ => Ok(unsafe { nth(x, index) }?.unwrap_or_else(|| unsafe { retained(not_found) })),
    }
}

/// `(get x key not-found)`, owned: the value at `key`, or `not-found` when
/// there is none, also for values that have no keys.
pub(crate) unsafe fn get_or(x: *mut Value, key: *mut Value, not_found: *mut Value) -> Raises<*mut Value> {
    match unsafe { type_of(x) }.lookup() {
        Some(l) if !unsafe { is_nil(x) } => unsafe { l.val_at_or(x, key, not_found) },
        _ => Ok(unsafe { retained(not_found) }),
    }
}

/// `(get x key)`: the value at `key`, or None when there is none, also for
/// values that have no keys.
pub(crate) unsafe fn get(x: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
    match unsafe { type_of(x) }.lookup() {
        Some(l) if !unsafe { is_nil(x) } => unsafe { l.val_at(x, key) },
        _ => Ok(None),
    }
}

/// `(contains? x key)`.
pub(crate) unsafe fn contains(x: *mut Value, key: *mut Value) -> Raises<bool> {
    if unsafe { is_nil(x) } {
        return Ok(false);
    }
    match unsafe { type_of(x) }.contains() {
        Some(c) => unsafe { c.contains_key(x, key) },
        None => Err(error(crate::error::Kind::IllegalArgument, format!("contains? is not supported on {}", crate::error::described(x)))),
    }
}

/// `(find x key)`: key's entry in an associative collection (a map, a
/// vector, or their transients), or nil; nil finds nothing.
pub(crate) unsafe fn find(x: *mut Value, key: *mut Value) -> Raises<*mut Value> {
    if unsafe { is_nil(x) } {
        return Ok(Value::nil());
    }
    let associative = match unsafe { crate::transient::transient_of(x) } {
        Some(t) => t.associative(),
        None => (unsafe { type_of(x) }).associative().is_some(),
    };
    if !associative {
        return Err(error(crate::error::Kind::IllegalArgument, format!("find is not supported on {}", crate::error::described(x))));
    }
    if !unsafe { contains(x, key) }? {
        return Ok(Value::nil());
    }
    let val = unsafe { get_or(x, key, Value::nil()) }?;
    let entry = unsafe { crate::collections::map_entry(key, val) };
    unsafe { clorus_release(val) };
    Ok(entry)
}

/// `(assoc x key val)`: nil is the empty map.
pub(crate) unsafe fn assoc(x: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
    if unsafe { is_nil(x) } {
        let empty = crate::map::clorus_map_empty();
        let result = unsafe { assoc(empty, key, val) };
        unsafe { clorus_release(empty) };
        return result;
    }
    match unsafe { type_of(x) }.associative() {
        Some(a) => unsafe { a.assoc(x, key, val) },
        None => Err(crate::protocols::cast_error(x, "clojure.lang.Associative")),
    }
}

/// A map pattern's value, as Clojure's destructuring takes it: a seq (the
/// keyword arguments of `& {:keys [a]}`) is converted by `seq_to_map`;
/// anything else is itself.
pub(crate) unsafe fn destructuring_map(x: *mut Value) -> Raises<*mut Value> {
    if unsafe { is_nil(x) } || unsafe { type_of(x) }.iseq().is_none() {
        Ok(unsafe { retained(x) })
    } else {
        unsafe { seq_to_map(x) }
    }
}

/// `(seq-to-map-for-destructuring s)`: keyword arguments as a map, as
/// `PersistentArrayMap.createAsIfByAssoc`. One item is itself (a map passed
/// alone), none the empty map; otherwise the map of the key-value pairs,
/// later keys winning, with an odd last item (a trailing map) conj'ed on.
pub(crate) unsafe fn seq_to_map(s: *mut Value) -> Raises<*mut Value> {
    let items = unsafe { items(s) }?;
    let release_all = |items: &[*mut Value]| crate::value::release_all(items.iter().copied());
    match items.len() {
        0 => return Ok(crate::map::clorus_map_empty()),
        1 => return Ok(items[0]),
        _ => {}
    }
    let mut map = crate::map::clorus_map_empty();
    let mut result = Ok(());
    for pair in items.chunks(2) {
        let next = match pair {
            [k, v] => unsafe { assoc(map, *k, *v) },
            [trailing] => unsafe { conj(map, *trailing) },
            _ => unreachable!("chunks of two"),
        };
        match next {
            Ok(next) => {
                unsafe { clorus_release(map) };
                map = next;
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    release_all(&items);
    match result {
        Ok(()) => Ok(map),
        Err(e) => {
            unsafe { clorus_release(map) };
            Err(e)
        }
    }
}

/// `(conj x item)`: onto nil, the list `(item)`.
pub(crate) unsafe fn conj(x: *mut Value, item: *mut Value) -> Raises<*mut Value> {
    if unsafe { is_nil(x) } {
        return Ok(unsafe { crate::list::clorus_list_cons(std::ptr::null_mut(), item) });
    }
    match unsafe { type_of(x) }.collection() {
        Some(c) => unsafe { c.conj(x, item) },
        None => Err(crate::protocols::cast_error(x, "clojure.lang.IPersistentCollection")),
    }
}

/// `(empty x)`: an empty collection of `x`'s kind, or nil for what is not
/// a collection.
pub(crate) unsafe fn empty(x: *mut Value) -> Raises<*mut Value> {
    match unsafe { type_of(x) }.collection() {
        // An empty collection of x's own kind keeps x's metadata, as each
        // of Clojure's persistent collections does; a seq's is () without.
        Some(c) if !unsafe { is_nil(x) } => Ok(crate::value::keeping_meta(x, unsafe { c.empty(x) }?)),
        _ => Ok(Value::nil()),
    }
}

/// `(last x)`: an indexed, counted collection answers at once; a seq is
/// walked.
pub(crate) unsafe fn last(x: *mut Value) -> Raises<*mut Value> {
    let t = unsafe { type_of(x) };
    if let (Some(c), Some(i)) = (t.counted(), t.indexed()) {
        let n = unsafe { c.count(x) }?;
        return Ok(if n == 0 { Value::nil() } else { (unsafe { i.nth(x, n - 1) })?.unwrap_or_else(Value::nil) });
    }
    let mut last = Value::nil();
    let mut s = unsafe { seq(x) }?;
    while !unsafe { is_nil(s) } {
        let next = match unsafe { seq_first(s) } {
            Ok(item) => {
                unsafe { clorus_release(last) };
                last = item;
                unsafe { step(s) }
            }
            Err(e) => {
                unsafe { clorus_release(s) };
                Err(e)
            }
        };
        match next {
            Ok(next) => s = next,
            Err(e) => {
                unsafe { clorus_release(last) };
                return Err(e);
            }
        }
    }
    unsafe { clorus_release(s) };
    Ok(last)
}

/// The items of `x`, owned, in order: every item realized.
/// Up to `limit` items of the seqable `x`, realized in order and owned, and
/// the seq of the items after them, owned (nil when there are none): what
/// `apply` realizes of its arguments, as Clojure's `RT.boundedLength`, no
/// further than the call needs. Borrows `x`.
pub(crate) unsafe fn items_up_to(x: *mut Value, limit: usize) -> Raises<(Vec<*mut Value>, *mut Value)> {
    let mut items = Vec::new();
    let mut s = unsafe { seq(x) }?;
    while !unsafe { is_nil(s) } && items.len() < limit {
        let next = match unsafe { seq_first(s) } {
            Ok(item) => {
                items.push(item);
                unsafe { step(s) }
            }
            Err(e) => {
                unsafe { clorus_release(s) };
                Err(e)
            }
        };
        match next {
            Ok(next) => s = next,
            Err(e) => {
                crate::value::release_all(items);
                return Err(e);
            }
        }
    }
    Ok((items, s))
}

pub(crate) unsafe fn items(x: *mut Value) -> Raises<Vec<*mut Value>> {
    use crate::value::release_all;
    let mut items = Vec::new();
    if let (Some(c), Some(i)) = (unsafe { type_of(x) }.counted(), unsafe { type_of(x) }.indexed()) {
        let n = unsafe { c.count(x) }?;
        for index in 0..n {
            match unsafe { i.nth(x, index) } {
                Ok(item) => items.push(item.unwrap_or_else(Value::nil)),
                Err(e) => {
                    release_all(items);
                    return Err(e);
                }
            }
        }
        return Ok(items);
    }
    let mut s = unsafe { seq(x) }?;
    while !unsafe { is_nil(s) } {
        let next = match unsafe { seq_first(s) } {
            Ok(item) => {
                items.push(item);
                unsafe { step(s) }
            }
            Err(e) => {
                unsafe { clorus_release(s) };
                Err(e)
            }
        };
        match next {
            Ok(next) => s = next,
            Err(e) => {
                release_all(items);
                return Err(e);
            }
        }
    }
    unsafe { clorus_release(s) };
    Ok(items)
}

/// A seq of `items` (borrowed), as a list; nil when there are none.
pub(crate) unsafe fn list_seq(items: &[*mut Value]) -> *mut Value {
    if items.is_empty() {
        return Value::nil();
    }
    let mut list = crate::list::clorus_list_empty();
    for &item in items.iter().rev() {
        let next = unsafe { crate::list::clorus_list_cons(list, item) };
        unsafe { clorus_release(list) };
        list = next;
    }
    list
}

/// An item of an `Indexed` that is a Clojure index: a long. Others are
/// not indexes (as `Util.isInteger` decides for `get` and `contains?`).
pub(crate) unsafe fn index_of(key: *mut Value) -> Option<i64> {
    (!key.is_null() && unsafe { crate::value::tag_of(key) } == ValueTag::Long).then(|| unsafe { crate::value::long_of(key) })
}

/// `val` retained, for returning it.
/// `(reduce f init coll)`, borrowing its arguments: by `coll`'s own
/// reduce when its type has one (a vector, a range, a type implementing
/// `IReduceInit`), else over its seq, where a reducible remainder (a
/// vector's seq) reduces itself. `reduced` says whether an accumulator is
/// a reduced value, at which the fold stops and which it returns as it
/// is. The result is owned.
pub(crate) unsafe fn reduce(f: *mut Value, init: *mut Value, coll: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
    if let Some(r) = unsafe { type_of(coll) }.reducible() {
        return unsafe { r.reduce(coll, f, init, reduced) };
    }
    let own = |interface| unsafe { crate::protocols::own_implementation(coll, interface) };
    if let Some(method) = own("clojure.lang.IReduceInit/reduce").or_else(|| own("clojure.lang.IReduce/reduce")) {
        return unsafe { crate::function::call(method, &[coll, f, init]) };
    }
    let mut acc = unsafe { retained(init) };
    let mut s = match unsafe { seq(coll) } {
        Ok(s) => s,
        Err(e) => {
            unsafe { clorus_release(acc) };
            return Err(e);
        }
    };
    while !unsafe { is_nil(s) } {
        if let Some(r) = unsafe { type_of(s) }.reducible() {
            let out = unsafe { r.reduce(s, f, acc, reduced) };
            unsafe { clorus_release(s) };
            unsafe { clorus_release(acc) };
            return out;
        }
        // A chunked seq is folded a chunk at a time, in this loop: a seq
        // of many chunks takes no stack.
        if let Some(c) = unsafe { type_of(s) }.chunked() {
            let folded = unsafe { c.chunked_first(s) }.and_then(|chunk| {
                let out = unsafe { type_of(chunk).reducible().expect("a chunk reduces").reduce(chunk, f, acc, reduced) };
                unsafe { clorus_release(chunk) };
                out
            });
            unsafe { clorus_release(acc) };
            acc = match folded {
                Ok(acc) => acc,
                Err(e) => {
                    unsafe { clorus_release(s) };
                    return Err(e);
                }
            };
            if reduced(acc) {
                unsafe { clorus_release(s) };
                return Ok(acc);
            }
            let next = unsafe { c.chunked_next(s) };
            unsafe { clorus_release(s) };
            s = match next {
                Ok(s) => s,
                Err(e) => {
                    unsafe { clorus_release(acc) };
                    return Err(e);
                }
            };
            continue;
        }
        // The call takes the accumulator's reference.
        let next = match unsafe { seq_first(s) } {
            Ok(item) => {
                let next = unsafe { crate::function::call_owning_first(f, &[acc, item]) };
                unsafe { clorus_release(item) };
                next
            }
            Err(e) => {
                unsafe { clorus_release(acc) };
                Err(e)
            }
        };
        acc = match next {
            Ok(acc) => acc,
            Err(e) => {
                unsafe { clorus_release(s) };
                return Err(e);
            }
        };
        if reduced(acc) {
            unsafe { clorus_release(s) };
            return Ok(acc);
        }
        s = match unsafe { step(s) } {
            Ok(s) => s,
            Err(e) => {
                unsafe { clorus_release(acc) };
                return Err(e);
            }
        };
    }
    Ok(acc)
}

/// `(__clorus_reduce f init coll reduced-type)`: `reduce` (see above),
/// where a reduced value is an instance of the type whose empty instance
/// is `reduced_type` (core's `Reduced`). Borrows its arguments.
///
/// # Safety
///
/// `f`, `init`, `coll` and `reduced_type` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_reduce(f: *mut Value, init: *mut Value, coll: *mut Value, reduced_type: *mut Value) -> *mut Value {
    unsafe {
        let reduced_info = crate::protocols::type_info(reduced_type);
        let reduced = |acc: *mut Value| match (crate::protocols::type_info(acc), reduced_info) {
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            _ => false,
        };
        reduce(f, init, coll, &reduced).unwrap_or_else(|e| e)
    }
}

pub(crate) unsafe fn retained(val: *mut Value) -> *mut Value {
    unsafe { clorus_retain(val) };
    val
}
