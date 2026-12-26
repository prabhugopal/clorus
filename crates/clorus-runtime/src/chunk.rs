//! Chunked seqs, as Clojure's: a seq that hands out its items a chunk at a
//! time, so a lazy transform (`map`, `filter`, `keep`, ...) makes one lazy
//! cell per chunk of up to 32 items instead of one per item.
//!
//! - A **chunk** (`ArrayChunk`) is a counted, indexed, reducible run of
//!   items. It owns its items, or, for a vector seq's chunk, holds the
//!   vector and reads the items in place from one of its leaves: a
//!   vector's leaves, and the filled slots of its tail, never change.
//! - A **chunk buffer** (`ChunkBuffer`) collects items with `chunk-append`
//!   until `chunk` makes them a chunk.
//! - A **chunked cons** (`ChunkedCons`) is a chunk followed by the rest of
//!   a seq: what `chunk-cons` makes.
//!
//! Vector seqs, ranges and chunked conses are chunked seqs (Clojure's
//! `IChunkedSeq`): `chunk-first` gives the first chunk and `chunk-next` /
//! `chunk-rest` the seq after it.

use std::sync::Arc;

use crate::interfaces::{Counted, ISeq, Indexed, Raises, Seqable, ValueType};
use crate::lock::SpinLock;
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// A chunk's items: its own, each retained, or a run read in place from
/// a value it holds (a vector, whose leaf the run is).
enum Items {
    Own(Vec<*mut Value>),
    Of { holder: *mut Value, start: *const *mut Value, len: usize },
}

// The items are reference-counted values that never change.
unsafe impl Send for Items {}
unsafe impl Sync for Items {}

impl Items {
    fn all(&self) -> &[*mut Value] {
        match self {
            Items::Own(items) => items,
            Items::Of { start, len, .. } => unsafe { std::slice::from_raw_parts(*start, *len) },
        }
    }
}

impl Drop for Items {
    fn drop(&mut self) {
        match self {
            Items::Own(items) => items.iter().for_each(|&item| unsafe { clorus_release(item) }),
            Items::Of { holder, .. } => unsafe { clorus_release(*holder) },
        }
    }
}

/// A chunk: the items of `items` from `off` on, shared with the chunks
/// `drop-first` made it from or makes from it.
pub(crate) struct Chunk {
    items: Arc<Items>,
    off: usize,
}

impl Chunk {
    fn items(&self) -> &[*mut Value] {
        &self.items.all()[self.off..]
    }

    fn value(self) -> *mut Value {
        Value::from_ptr(ValueTag::Chunk, crate::value::small(self) as *mut u8)
    }
}

/// A chunk of `items`, whose references it takes.
pub(crate) fn of_items(items: Vec<*mut Value>) -> *mut Value {
    Chunk { items: Arc::new(Items::Own(items)), off: 0 }.value()
}

/// A chunk reading `items` in place from `holder` (borrowed; the chunk
/// retains it), which keeps them alive and unchanged.
pub(crate) unsafe fn of_run(holder: *mut Value, items: &[*mut Value]) -> *mut Value {
    unsafe { clorus_retain(holder) };
    Chunk { items: Arc::new(Items::Of { holder, start: items.as_ptr(), len: items.len() }), off: 0 }.value()
}

unsafe fn chunk_of<'a>(val: *mut Value) -> &'a Chunk {
    unsafe { &*((*val).as_ptr() as *const Chunk) }
}

/// Items being collected for a chunk: gone once `chunk` has made them
/// one, while the buffer keeps their count, as Clojure's.
pub(crate) struct ChunkBuffer(SpinLock<Collected>);

struct Collected {
    items: Option<Vec<*mut Value>>,
    count: usize,
}

// The items are reference-counted values, shared under the lock.
unsafe impl Send for ChunkBuffer {}
unsafe impl Sync for ChunkBuffer {}

impl Drop for ChunkBuffer {
    fn drop(&mut self) {
        if let Some(items) = self.0.get_mut().items.take() {
            crate::value::release_all(items);
        }
    }
}

unsafe fn buffer_of<'a>(val: *mut Value) -> Option<&'a ChunkBuffer> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::ChunkBuffer).then(|| unsafe { &*((*val).as_ptr() as *const ChunkBuffer) })
}

/// A chunk followed by the rest of a seq.
pub(crate) struct ChunkedCons {
    /// A chunk with more than `off` items, retained.
    chunk: *mut Value,
    /// Where in the chunk this seq starts: stepping along a chunk makes
    /// a cons and no new chunk.
    off: usize,
    /// The seq after the chunk's items, retained; nil when there is none.
    more: *mut Value,
}

// Both parts are reference-counted values that never change.
unsafe impl Send for ChunkedCons {}
unsafe impl Sync for ChunkedCons {}

impl Drop for ChunkedCons {
    fn drop(&mut self) {
        unsafe { clorus_release(self.chunk) };
        unsafe { clorus_release(self.more) };
    }
}

impl ChunkedCons {
    /// A chunked cons of `chunk` from `off` and `more`, whose references
    /// it takes.
    fn value(chunk: *mut Value, off: usize, more: *mut Value) -> *mut Value {
        Value::from_ptr(ValueTag::ChunkedCons, crate::value::small(ChunkedCons { chunk, off, more }) as *mut u8)
    }

    /// Its items: the chunk's from `off`.
    unsafe fn items<'a>(&self) -> &'a [*mut Value] {
        &unsafe { chunk_of(self.chunk) }.items()[self.off..]
    }
}

unsafe fn cons_of<'a>(val: *mut Value) -> &'a ChunkedCons {
    unsafe { &*((*val).as_ptr() as *const ChunkedCons) }
}

/// Free what a chunk, chunk buffer or chunked cons value holds.
pub(crate) unsafe fn release(val: *mut Value) {
    let ptr = unsafe { (*val).as_ptr() };
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Chunk => unsafe { crate::value::free_small(ptr as *mut Chunk) },
        ValueTag::ChunkBuffer => drop(unsafe { Box::from_raw(ptr as *mut ChunkBuffer) }),
        ValueTag::ChunkedCons => unsafe { crate::value::free_small(ptr as *mut ChunkedCons) },
        tag => unreachable!("not a chunk value: {tag:?}"),
    }
}

/// `f` (borrowed) folded over `items` from `acc` (owned), as `reduce`
/// takes them: stops at a reduced value.
unsafe fn fold(items: &[*mut Value], f: *mut Value, mut acc: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
    for &item in items {
        let next = unsafe { crate::function::call(f, &[acc, item]) };
        unsafe { clorus_release(acc) };
        acc = next?;
        if reduced(acc) {
            break;
        }
    }
    Ok(acc)
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

pub(crate) struct ChunkType;
pub(crate) static CHUNK: ChunkType = ChunkType;

impl ValueType for ChunkType {
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn crate::interfaces::IReduceInit> {
        Some(self)
    }
}

impl Counted for ChunkType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { chunk_of(this) }.items().len() as i64)
    }
}

impl Indexed for ChunkType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let items = unsafe { chunk_of(this) }.items();
        Ok(usize::try_from(index).ok().and_then(|i| items.get(i)).map(|&item| unsafe { crate::interfaces::retained(item) }))
    }
}

impl crate::interfaces::IReduceInit for ChunkType {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        unsafe { fold(chunk_of(this).items(), f, crate::interfaces::retained(init), reduced) }
    }
}

pub(crate) struct ChunkBufferType;
pub(crate) static CHUNK_BUFFER: ChunkBufferType = ChunkBufferType;

impl ValueType for ChunkBufferType {
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
}

impl Counted for ChunkBufferType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        let buffer = unsafe { buffer_of(this) }.expect("a chunk buffer");
        Ok(buffer.0.lock().count as i64)
    }
}

pub(crate) struct ChunkedConsType;
pub(crate) static CHUNKED_CONS: ChunkedConsType = ChunkedConsType;

impl ValueType for ChunkedConsType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn chunked(&self) -> Option<&dyn crate::interfaces::IChunkedSeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn crate::interfaces::IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

impl crate::interfaces::IPersistentCollection for ChunkedConsType {
    /// Onto a seq, conj adds at the front.
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::seq_node::cons_result(item, this) }
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::list::clorus_list_empty())
    }
}

impl crate::interfaces::IObj for ChunkedConsType {
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        let cons = unsafe { cons_of(this) };
        unsafe { clorus_retain(cons.chunk) };
        unsafe { clorus_retain(cons.more) };
        Ok(ChunkedCons::value(cons.chunk, cons.off, cons.more))
    }
}

impl Seqable for ChunkedConsType {
    /// A chunked cons is never empty: its own seq.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { crate::interfaces::retained(this) })
    }
}

impl ISeq for ChunkedConsType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { crate::interfaces::retained(cons_of(this).items()[0]) })
    }
    /// The chunk's other items, sharing it, then the rest of the seq.
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let cons = unsafe { cons_of(this) };
        unsafe { clorus_retain(cons.more) };
        if unsafe { cons.items() }.len() > 1 {
            unsafe { clorus_retain(cons.chunk) };
            return Ok(ChunkedCons::value(cons.chunk, cons.off + 1, cons.more));
        }
        if unsafe { crate::interfaces::is_nil(cons.more) } {
            unsafe { clorus_release(cons.more) };
            return Ok(crate::list::clorus_list_empty());
        }
        Ok(cons.more)
    }
}

impl crate::interfaces::IChunkedSeq for ChunkedConsType {
    /// The chunk from where this seq starts in it, sharing its items.
    unsafe fn chunked_first(&self, this: *mut Value) -> Raises<*mut Value> {
        let cons = unsafe { cons_of(this) };
        if cons.off == 0 {
            return Ok(unsafe { crate::interfaces::retained(cons.chunk) });
        }
        let chunk = unsafe { chunk_of(cons.chunk) };
        Ok(Chunk { items: chunk.items.clone(), off: chunk.off + cons.off }.value())
    }
    unsafe fn chunked_more(&self, this: *mut Value) -> Raises<*mut Value> {
        let more = unsafe { cons_of(this) }.more;
        Ok(if unsafe { crate::interfaces::is_nil(more) } { crate::list::clorus_list_empty() } else { unsafe { crate::interfaces::retained(more) } })
    }
}

// ---------------------------------------------------------------------------
// clojure.core's chunk functions
// ---------------------------------------------------------------------------

unsafe fn chunked_seq<'a>(s: *mut Value) -> Raises<&'a dyn crate::interfaces::IChunkedSeq> {
    (unsafe { crate::interfaces::type_of(s) }).chunked().ok_or_else(|| crate::protocols::cast_error(s, "clojure.lang.IChunkedSeq"))
}

fn raised(result: Raises<*mut Value>) -> *mut Value {
    result.unwrap_or_else(|exception| exception)
}

/// `(chunked-seq? s)`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_chunked_seq(s: *mut Value) -> *mut Value {
    unsafe { Value::boolean(crate::interfaces::type_of(s).chunked().is_some()) }
}

/// Whether `coll` drops its first items at once (Clojure's `IDrop`).
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_idrop(coll: *mut Value) -> *mut Value {
    unsafe { Value::boolean(crate::interfaces::type_of(coll).idrop().is_some()) }
}

/// `(.drop coll n)` of a collection that implements `IDrop`, `n` a
/// positive number: the seq after its first `n` items, a fraction rounded
/// up as Clojure's `drop` does, or nil. Borrows both.
///
/// # Safety
///
/// `coll` and `n` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_idrop(coll: *mut Value, n: *mut Value) -> *mut Value {
    let n = match unsafe { crate::arithmetic::num(n) } {
        Ok(crate::arithmetic::Num::Long(n)) => n.max(0) as u64,
        Ok(other) => other.as_f64().ceil().max(0.0) as u64,
        Err(e) => return e,
    };
    raised(match unsafe { crate::interfaces::type_of(coll) }.idrop() {
        Some(d) => unsafe { d.drop(coll, n) },
        None => Err(crate::error::raise(crate::error::Kind::IllegalArgument, "collection does not drop its items at once")),
    })
}

/// `(chunk-first s)`: the first chunk of the chunked seq `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_first(s: *mut Value) -> *mut Value {
    unsafe { raised(chunked_seq(s).and_then(|c| c.chunked_first(s))) }
}

/// `(chunk-next s)`: the seq after `s`'s first chunk, or nil.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_next(s: *mut Value) -> *mut Value {
    unsafe { raised(chunked_seq(s).and_then(|c| c.chunked_next(s))) }
}

/// `(chunk-rest s)`: what follows `s`'s first chunk, not realized, or `()`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_rest(s: *mut Value) -> *mut Value {
    unsafe { raised(chunked_seq(s).and_then(|c| c.chunked_more(s))) }
}

/// `(chunk-buffer capacity)`.
///
/// # Safety
///
/// `capacity` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_buffer(capacity: *mut Value) -> *mut Value {
    unsafe {
        let capacity = if !capacity.is_null() && crate::value::tag_of(capacity) == ValueTag::Long { crate::value::long_of(capacity).clamp(0, 1 << 20) } else { 32 };
        let buffer = ChunkBuffer(SpinLock::new(Collected { items: Some(Vec::with_capacity(capacity as usize)), count: 0 }));
        Value::from_ptr(ValueTag::ChunkBuffer, Box::into_raw(Box::new(buffer)) as *mut u8)
    }
}

/// `(chunk-append b x)`: `x` added to the chunk buffer `b`; nil.
///
/// # Safety
///
/// `b` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_append(b: *mut Value, x: *mut Value) -> *mut Value {
    let Some(buffer) = (unsafe { buffer_of(b) }) else {
        return crate::protocols::cast_error(b, "clojure.lang.ChunkBuffer");
    };
    let mut collected = buffer.0.lock();
    match collected.items.as_mut() {
        Some(items) => items.push(unsafe { crate::interfaces::retained(x) }),
        None => return crate::error::raise(crate::error::Kind::Nil, "chunk-append to a chunk buffer after chunk"),
    }
    collected.count += 1;
    Value::nil()
}

/// `(chunk b)`: the chunk of the buffer `b`'s items; `b` takes no more.
///
/// # Safety
///
/// `b` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk(b: *mut Value) -> *mut Value {
    unsafe {
        let Some(buffer) = buffer_of(b) else {
            return crate::protocols::cast_error(b, "clojure.lang.ChunkBuffer");
        };
        match buffer.0.lock().items.take() {
            Some(items) => of_items(items),
            None => crate::error::raise(crate::error::Kind::Nil, "chunk of a chunk buffer already chunked"),
        }
    }
}

/// `(chunk-cons chunk rest)`: `rest` itself when the chunk is empty, as
/// Clojure's.
///
/// # Safety
///
/// `chunk` and `rest` are live values (`chunk` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chunk_cons(chunk: *mut Value, rest: *mut Value) -> *mut Value {
    unsafe {
        if chunk.is_null() || crate::value::tag_of(chunk) != ValueTag::Chunk {
            return crate::protocols::cast_error(chunk, "clojure.lang.IChunk");
        }
        if chunk_of(chunk).items().is_empty() {
            return crate::interfaces::retained(rest);
        }
        ChunkedCons::value(crate::interfaces::retained(chunk), 0, crate::interfaces::retained(rest))
    }
}
