//! Core Value type for Clorus runtime
//!
//! All values in Clorus are represented as tagged pointers with reference counting.
//! This enables efficient persistent data structures with structural sharing.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::fmt;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

static GENSYM_SEQ: AtomicU64 = AtomicU64::new(1);

static VALUE_METADATA: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();


/// The metadata table. Only values whose header has `HEADER_HAS_METADATA`
/// have an entry, so values without metadata never take this lock.
fn metadata_table() -> std::sync::MutexGuard<'static, HashMap<usize, usize>> {
    VALUE_METADATA
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn value_meta_get(val: *mut Value) -> *mut Value {
    if val.is_null() || !unsafe { header_of(val).has_metadata() } {
        return Value::nil();
    }
    let meta = metadata_table().get(&(val as usize)).copied().unwrap_or(0) as *mut Value;
    if meta.is_null() {
        return Value::nil();
    }
    unsafe { clorus_retain(meta) };
    meta
}

/// The Clojure-facing name of a value kind, for error messages.
pub fn tag_name(tag: ValueTag) -> &'static str {
    match tag {
        ValueTag::Nil => "nil",
        ValueTag::Long => "long",
        ValueTag::Double => "double",
        ValueTag::BigInt => "BigInt",
        ValueTag::Ratio => "ratio",
        ValueTag::Decimal => "BigDecimal",
        ValueTag::Bool => "boolean",
        ValueTag::String => "string",
        ValueTag::Char => "char",
        ValueTag::Keyword => "keyword",
        ValueTag::Symbol => "symbol",
        ValueTag::List => "list",
        ValueTag::Vector => "vector",
        ValueTag::HashMap | ValueTag::Record => "map",
        ValueTag::HashSet => "set",
        ValueTag::Function => "function",
        ValueTag::MultiArityFunction => "function",
        ValueTag::Atom => "atom",
        ValueTag::Ref => "ref",
        ValueTag::Agent => "agent",
        ValueTag::Channel => "channel",
        ValueTag::Var => "var",
        ValueTag::Exception => "exception",
        ValueTag::Regex => "regex",
        ValueTag::Deferred => "deferred",
        ValueTag::Namespace => "namespace",
        ValueTag::Writer => "writer",
        ValueTag::Transient => "transient",
        ValueTag::Array => "array",
        ValueTag::Uuid => "uuid",
        ValueTag::Inst => "inst",
        ValueTag::Reader => "reader",
        ValueTag::Host => "object",
        ValueTag::LazySeq => "lazy-seq",
        ValueTag::SeqNode => "seq",
        ValueTag::VectorSeq | ValueTag::Range | ValueTag::ChunkedCons | ValueTag::NativeSeq => "seq",
        ValueTag::Chunk => "chunk",
        ValueTag::ChunkBuffer => "chunk-buffer",
    }
}

pub(crate) fn metadata_type_error(op: &str, meta: *mut Value) -> *mut Value {
    crate::error::raise(
        crate::error::Kind::Cast,
        &format!("{op}: metadata must be a map or nil, got {}", crate::error::described(meta)),
    )
}

/// A map of keyword keys to values. Takes ownership of the values.
pub fn keyword_map(entries: &[(&str, *mut Value)]) -> *mut Value {
    let mut map = crate::map::clorus_map_empty();
    for (key, value) in entries {
        // assoc leaves the map it is given as it is: release it.
        let key = Value::keyword(key);
        let next = unsafe { crate::map::clorus_map_assoc(map, key, *value) };
        unsafe { clorus_release(key) };
        unsafe { clorus_release(*value) };
        unsafe { clorus_release(map) };
        map = next;
    }
    map
}

pub(crate) fn value_meta_set(val: *mut Value, meta: *mut Value) {
    if val.is_null() {
        return;
    }
    let store = match unsafe { (!meta.is_null()).then(|| tag_of(meta)) } {
        None | Some(ValueTag::Nil) => false,
        Some(ValueTag::HashMap | ValueTag::Record) => true,
        Some(_) => return,
    };
    if store {
        unsafe { clorus_retain(meta) };
    }

    let old = {
        let mut table = metadata_table();
        let old = if store {
            table.insert(val as usize, meta as usize)
        } else {
            table.remove(&(val as usize))
        };
        if !is_immediate(val) {
            unsafe { header_of(val).set_has_metadata(store) };
        }
        old
    };
    // Released after the lock is dropped: freeing the old map may free
    // values that have metadata of their own.
    if let Some(old) = old {
        unsafe { clorus_release(old as *mut Value) };
    }
}

pub(crate) fn value_meta_clear(val: *mut Value) {
    if val.is_null() || !unsafe { header_of(val).has_metadata() } {
        return;
    }
    let old = metadata_table().remove(&(val as usize));
    unsafe { header_of(val).set_has_metadata(false) };
    if let Some(old) = old {
        unsafe { clorus_release(old as *mut Value) };
    }
}




/// Type tags for different kinds of values
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueTag {
    Long = 0,      // i64 integer (NEW: primary integer type)
    Double = 1,    // f64 floating point (RENAMED from Number)
    List = 2,      // Shifted by 1
    Vector = 3,
    HashMap = 4,
    String = 5,
    Keyword = 6,
    Symbol = 7,
    Bool = 8,
    Nil = 9,
    HashSet = 10,
    Atom = 11,
    Ref = 12,
    Agent = 13,
    Channel = 14,
    Function = 15,
    Var = 16,  // Var for dynamic bindings (shifted by 1)
    MultiArityFunction = 17,  // Multi-arity function with runtime dispatch
    Exception = 19,      // Language-level exception payload wrapper
    LazySeq = 21,        // Cached zero-arity thunk (see crate::lazy_seq)
    SeqNode = 22,        // Immutable head plus a list/lazy/general sequence tail
    /// Unicode scalar character. Kept at the end so existing ABI tag values
    /// remain stable for generated code and bridge libraries.
    Char = 23,
    /// A non-copying sequence cursor over an immutable vector.
    VectorSeq = 24,
    /// A compiled regular expression (see crate::regex).
    Regex = 25,
    /// A delay, promise, future or volatile (see crate::deferred).
    Deferred = 26,
    /// A namespace (see crate::namespace).
    Namespace = 27,
    /// A writer: stdout, stderr or a string writer (see crate::writer).
    Writer = 28,
    /// A transient vector, map or set (see crate::transient).
    Transient = 29,
    /// A Java-style array: primitive elements unboxed (see crate::array).
    Array = 30,
    /// A UUID, its 128 bits (see crate::instant).
    Uuid = 31,
    /// An instant, milliseconds since the epoch, as `#inst` reads it (see
    /// crate::instant).
    Inst = 32,
    /// A reader: stdin, or a string reader (see crate::input).
    Reader = 33,
    /// An integer of any size, Clojure's BigInt (see crate::bignum).
    BigInt = 34,
    /// An exact fraction, Clojure's Ratio (see crate::bignum).
    Ratio = 35,
    /// A host object: a regex matcher, a file, ... (see crate::host).
    Host = 36,
    /// An exact decimal, Clojure's BigDecimal (see crate::decimal).
    Decimal = 37,
    /// Clojure's LongRange: `(range start end step)` of longs (see
    /// crate::range).
    Range = 38,
    /// A chunk of a chunked seq, Clojure's ArrayChunk (see crate::chunk).
    Chunk = 39,
    /// Items collected for a chunk: `chunk-buffer`.
    ChunkBuffer = 40,
    /// A chunk followed by a seq: `chunk-cons`.
    ChunkedCons = 41,
    /// A seq implemented in Rust, of a kind of its own (Clojure's Repeat,
    /// Iterate, Cycle; see crate::native_seq).
    NativeSeq = 42,
    /// A `defrecord`'s instance: its type and fields in one block, a
    /// primitive field raw (see crate::record).
    Record = 43,
}

impl ValueTag {
    /// A seq's kind: a list, a lazy seq, a cons, a vector's seq or a range.
    /// The one list of them, for the places that treat every seq alike.
    #[inline]
    pub(crate) fn is_seq(self) -> bool {
        matches!(
            self,
            ValueTag::List
                | ValueTag::LazySeq
                | ValueTag::SeqNode
                | ValueTag::VectorSeq
                | ValueTag::Range
                | ValueTag::ChunkedCons
                | ValueTag::NativeSeq
        )
    }
}

/// Header for all heap-allocated values
///
/// Contains reference count and type tag.
/// Reference count uses atomic operations for thread safety.
#[repr(C)]
pub struct Header {
    /// Reference count - number of pointers to this value
    refcount: AtomicU64,
    /// Type tag identifying what kind of value this is
    tag: ValueTag,
    /// `HEADER_HAS_METADATA` and future per-value flags. Sits in what was
    /// padding, so `Value` stays 24 bytes and the tag offset is unchanged.
    pub(crate) flags: AtomicU8,
}

/// A long in 63 bits is held in its pointer, not in a box: the number
/// shifted up one, with the lowest bit set, which no box's address has
/// (boxes are 8-aligned). It allocates nothing and is never freed: retain
/// and release leave it alone, as OCaml's and Chez Scheme's integers. A
/// long that needs all 64 bits, or one narrowed to an int (`(int x)`), is
/// boxed as before; both forms read the same through `tag_of` and
/// `long_of`, so nothing else tells them apart.
const IMMEDIATE: usize = 1;

/// The longs a pointer holds: those that shift up one without overflow.
const IMMEDIATE_MIN: i64 = i64::MIN >> 1;
const IMMEDIATE_MAX: i64 = i64::MAX >> 1;

/// Whether `val` is a long held in its pointer.
#[inline(always)]
pub fn is_immediate(val: *const Value) -> bool {
    val as usize & IMMEDIATE != 0
}

/// The tag of `val`: a held long's is Long.
///
/// # Safety
///
/// `val` is a live value: see the [calling convention](crate#calling-convention).
#[inline(always)]
pub unsafe fn tag_of(val: *const Value) -> ValueTag {
    if is_immediate(val) {
        ValueTag::Long
    } else {
        unsafe { (*val).header.tag }
    }
}

/// The long `val` holds, held in its pointer or boxed.
///
/// # Safety
///
/// `val` is a live value whose tag is Long: see the [calling convention](crate#calling-convention).
#[inline(always)]
pub unsafe fn long_of(val: *const Value) -> i64 {
    if is_immediate(val) {
        (val as isize >> 1) as i64
    } else {
        unsafe { (*val).data.long }
    }
}

/// What a held long's header reads as: a long that is never freed and has
/// no metadata or flags. Nothing writes it: `make_permanent` and metadata
/// leave held longs alone, and the count of an uncounted header is never
/// changed.
static IMMEDIATE_HEADER: Header =
    Header { refcount: AtomicU64::new(shared::UNCOUNTED), tag: ValueTag::Long, flags: AtomicU8::new(0) };

/// Whether `val` is never freed: nil, a long held in its pointer, or a
/// value made permanent (a literal, an interned symbol, a top-level
/// function). Only for a value its caller knows to be alive.
pub(crate) fn never_freed(val: *mut Value) -> bool {
    val.is_null() || is_immediate(val) || unsafe { header_of(val).refcount() } == shared::UNCOUNTED
}

/// The header of `val`, which must not be null.
#[inline(always)]
pub(crate) unsafe fn header_of<'a>(val: *const Value) -> &'a Header {
    if is_immediate(val) {
        &IMMEDIATE_HEADER
    } else {
        unsafe { &(*val).header }
    }
}

/// In a `debug-rc` build, a method of `Value` called on a long held in its
/// pointer fails at once: such a read must go through `tag_of`, `long_of`
/// or `header_of`.
#[inline(always)]
fn check_boxed(val: &Value) {
    if cfg!(feature = "debug-rc") && is_immediate(val) {
        panic!("a long held in its pointer was read as a box");
    }
}

/// Values the whole program shares, as the JVM shares Clojure's `nil` and
/// booleans: nil, true and false. Making one allocates nothing; its reference
/// count is `UNCOUNTED`, which retains and releases leave alone, so it is
/// never freed. A `debug-rc` build allocates them as any other value, so
/// its double-free detection covers them too.
mod shared {
    use super::{Header, Value, ValueData, ValueTag};
    use std::sync::atomic::{AtomicU64, AtomicU8};

    /// The reference count of a shared value; no counted value reaches it.
    pub(super) const UNCOUNTED: u64 = 1 << 62;

    const fn value(tag: ValueTag, data: ValueData) -> Value {
        Value { header: Header { refcount: AtomicU64::new(UNCOUNTED), tag, flags: AtomicU8::new(0) }, data }
    }

    struct Values {
        nil: Value,
        yes: Value,
        no: Value,
    }

    // Only the atomic header is ever written, and a shared value's never is.
    unsafe impl Sync for Values {}

    static VALUES: Values = Values {
        nil: value(ValueTag::Nil, ValueData { long: 0 }),
        yes: value(ValueTag::Bool, ValueData { boolean: 1.0 }),
        no: value(ValueTag::Bool, ValueData { boolean: 0.0 }),
    };

    fn of(value: &'static Value) -> Option<*mut Value> {
        if cfg!(feature = "debug-rc") {
            None
        } else {
            Some(value as *const Value as *mut Value)
        }
    }

    pub(super) fn nil() -> Option<*mut Value> {
        of(&VALUES.nil)
    }

    pub(super) fn boolean(b: bool) -> Option<*mut Value> {
        of(if b { &VALUES.yes } else { &VALUES.no })
    }
}

/// The value has an entry in the metadata table.
const HEADER_HAS_METADATA: u8 = 1;

/// The value is a vector of two that is an entry of a map, Clojure's
/// MapEntry: what `key` and `val` take. Set once, when it is made.
pub(crate) const HEADER_MAP_ENTRY: u8 = 2;

/// The value is an exception's payload with frames in the trace table
/// (see `trace`).
pub(crate) const HEADER_HAS_TRACE: u8 = 4;

/// The value lives as long as the program: a string literal's string (see
/// `clorus_string_literal`) or an interned symbol. Set once, when it is
/// made.
pub(crate) const HEADER_LITERAL: u8 = 8;

/// A long narrowed to Java's int, short or byte, as `(int x)` and
/// `Integer/parseInt` give one: which of them, in these two bits (see
/// `Narrow`). Only `class`, `type` and `instance?` read it; everywhere else
/// it is the long it holds, as Clojure's Integer equals, hashes and
/// computes as its long (arithmetic gives a Long).
const HEADER_NARROW: u8 = 16 | 32;

/// Which of Java's narrower integer boxes a long is (`HEADER_NARROW`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Narrow {
    Int = 16,
    Short = 32,
    Byte = 48,
}

impl Narrow {
    /// The class of a long narrowed so.
    pub fn class(self) -> &'static str {
        match self {
            Narrow::Int => "Integer",
            Narrow::Short => "Short",
            Narrow::Byte => "Byte",
        }
    }

    /// The box an integer of `bits` bits is, as Java's (64 is a long).
    pub fn of_bits(bits: i64) -> Option<Narrow> {
        match bits {
            32 => Some(Narrow::Int),
            16 => Some(Narrow::Short),
            8 => Some(Narrow::Byte),
            _ => None,
        }
    }
}

/// Make `val`, which lives as long as the program, permanent: flagged so,
/// and uncounted, as the shared small numbers are, except in the
/// memory-checking build, where what keeps it alive holds a counted
/// reference so a release too many is still reported.
pub(crate) unsafe fn make_permanent(val: *mut Value) {
    if is_immediate(val) {
        return;
    }
    (unsafe { header_of(val) }).set_flag(HEADER_LITERAL);
    if !cfg!(feature = "debug-rc") {
        (unsafe { header_of(val) }).refcount.store(shared::UNCOUNTED, Ordering::Relaxed);
    }
}

impl Header {
    pub fn new(tag: ValueTag) -> Self {
        Header {
            refcount: AtomicU64::new(1), // Start with refcount = 1
            tag,
            flags: AtomicU8::new(0),
        }
    }

    #[inline]
    pub fn retain(&self) {
        // A shared value (see `shared`) is not counted.
        if self.refcount.load(Ordering::Relaxed) >= shared::UNCOUNTED {
            return;
        }
        // A new reference can only be made from an existing one, so no
        // ordering is needed (as in `Arc::clone`).
        self.refcount.fetch_add(1, Ordering::Relaxed);
    }

    /// Drop one reference; true when it was the last. As in `Arc::drop`,
    /// the decrement is `Release` and the last owner then synchronizes with
    /// every earlier decrement, so other threads' writes to the value happen
    /// before it is freed. An `Acquire` load does that as a fence would, and
    /// ThreadSanitizer understands it (it does not model fences; `Arc` makes
    /// the same choice).
    #[inline]
    pub fn release(&self) -> bool {
        if self.refcount.load(Ordering::Relaxed) >= shared::UNCOUNTED {
            return false;
        }
        last_reference(&self.refcount)
    }

    #[inline]
    pub(crate) fn has_metadata(&self) -> bool {
        self.flags.load(Ordering::Acquire) & HEADER_HAS_METADATA != 0
    }

    #[inline]
    fn set_has_metadata(&self, present: bool) {
        if present {
            self.flags.fetch_or(HEADER_HAS_METADATA, Ordering::Release);
        } else {
            self.flags.fetch_and(!HEADER_HAS_METADATA, Ordering::Release);
        }
    }

    /// Whether nothing but a narrowed long's box (`HEADER_NARROW`) is set:
    /// a number with nothing else to drop.
    #[inline]
    fn has_only_number_flags(&self) -> bool {
        self.flags.load(Ordering::Acquire) & !HEADER_NARROW == 0
    }

    /// Which narrower box a long is, if any (`HEADER_NARROW`).
    pub fn narrow(&self) -> Option<Narrow> {
        match self.flags.load(Ordering::Acquire) & HEADER_NARROW {
            16 => Some(Narrow::Int),
            32 => Some(Narrow::Short),
            48 => Some(Narrow::Byte),
            _ => None,
        }
    }

    /// Whether the flag `flag` (`HEADER_HAS_TRACE`, ...) is set.
    #[inline]
    pub(crate) fn has_flag(&self, flag: u8) -> bool {
        self.flags.load(Ordering::Acquire) & flag != 0
    }

    /// Set the flag `flag`; true when it was not set before.
    #[inline]
    pub(crate) fn set_flag(&self, flag: u8) -> bool {
        self.flags.fetch_or(flag, Ordering::AcqRel) & flag == 0
    }

    #[inline]
    pub(crate) fn is_literal(&self) -> bool {
        self.flags.load(Ordering::Acquire) & HEADER_LITERAL != 0
    }

    #[inline]
    pub(crate) fn is_map_entry(&self) -> bool {
        self.flags.load(Ordering::Acquire) & HEADER_MAP_ENTRY != 0
    }

    /// Is this the only reference to the value? Then its holder may
    /// change it in place. `Acquire`, so every other owner's release of
    /// it happens before the change.
    #[inline]
    pub(crate) fn is_unique(&self) -> bool {
        self.refcount.load(Ordering::Acquire) == 1
    }

    #[inline]
    pub fn refcount(&self) -> u64 {
        self.refcount.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn tag(&self) -> ValueTag {
        self.tag
    }
}

/// Byte offset of the type tag within a `Value`. Generated code reads the
/// tag inline (for example to test for exceptions after every call), so it
/// must use this constant rather than assume a layout.
pub const VALUE_TAG_OFFSET: usize =
    std::mem::offset_of!(Value, header) + std::mem::offset_of!(Header, tag);

/// Byte offset of a value's payload: a Long's i64, a Double's f64. Compiled
/// code reads a number from it without a call.
pub const VALUE_DATA_OFFSET: usize = std::mem::offset_of!(Value, data);

/// The size of a `Value`, for compiled code that reads a held long's tag
/// or number from a value-shaped constant (see `is_immediate`).
pub const VALUE_SIZE: usize = std::mem::size_of::<Value>();

/// The bit set in a pointer that holds a long, and the longs it can hold:
/// compiled code makes and reads them inline.
pub const IMMEDIATE_BIT: u64 = IMMEDIATE as u64;

/// Value representation
///
/// Small values (numbers, bools, nil) are stored inline.
/// Large values (lists, vectors, maps) are stored as pointers to heap.
#[repr(C)]
pub union ValueData {
    /// Inline Long (i64) value
    long: i64,
    /// Inline Double (f64) value
    double: f64,
    /// Inline boolean (0.0 = false, 1.0 = true)
    boolean: f64,
    /// Inline Unicode scalar value for Char.
    character: u32,
    /// Pointer to heap-allocated data
    ptr: *mut u8,
}

/// A Clorus value
///
/// This is the type that LLVM code manipulates.
/// It's designed to be FFI-safe and passed by value.
#[repr(C)]
pub struct Value {
    /// Value header (refcount + tag)
    header: Header,
    /// Value data (inline or pointer)
    data: ValueData,
}

impl Value {
    /// Create a Long (i64) value
    /// `n` as Java's int, short or byte box (`(int x)`): a long of its
    /// own, which `class` names `narrow`'s class.
    pub fn narrowed(n: i64, narrow: Narrow) -> *mut Self {
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Long),
            data: ValueData { long: n },
        });
        crate::rc_debug::on_alloc(val, ValueTag::Long);
        unsafe { header_of(val).set_flag(narrow as u8) };
        val
    }

    pub fn long(n: i64) -> *mut Self {
        if (IMMEDIATE_MIN..=IMMEDIATE_MAX).contains(&n) {
            return ((n << 1) as usize | IMMEDIATE) as *mut Self;
        }
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Long),
            data: ValueData { long: n },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Long);
        ptr
    }

    /// Create a Double (f64) value
    pub fn double(n: f64) -> *mut Self {
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Double),
            data: ValueData { double: n },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Double);
        ptr
    }

    /// Create a boolean value
    pub fn boolean(b: bool) -> *mut Self {
        if let Some(shared) = shared::boolean(b) {
            return shared;
        }
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Bool),
            data: ValueData {
                boolean: if b { 1.0 } else { 0.0 },
            },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Bool);
        ptr
    }

    /// Create a nil value
    pub fn nil() -> *mut Self {
        if let Some(shared) = shared::nil() {
            return shared;
        }
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Nil),
            data: ValueData { long: 0 },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Nil);
        ptr
    }

    /// Create a string value
    pub fn string(s: &str) -> *mut Self {
        let boxed_string = Box::new(s.to_string());
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::String),
            data: ValueData {
                ptr: Box::into_raw(boxed_string) as *mut u8,
            },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::String);
        ptr
    }

    /// Create a Unicode scalar character value.
    pub fn char(ch: char) -> *mut Self {
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Char),
            data: ValueData { character: ch as u32 },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Char);
        ptr
    }

    /// The keyword named `s`. Keywords are interned: one value per name,
    /// which lives for the whole program (`clorus_release` never frees one).
    pub fn keyword(s: &str) -> *mut Self {
        crate::keyword::intern_keyword(s)
    }

    /// A new keyword value, for the intern table alone.
    pub(crate) fn new_keyword(s: &str) -> *mut Self {
        let boxed_string = Box::new(s.to_string());
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Keyword),
            data: ValueData {
                ptr: Box::into_raw(boxed_string) as *mut u8,
            },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Keyword);
        ptr
    }

    /// Create a symbol value
    /// Note: Symbols should be interned via symbol::intern_symbol for efficiency.
    pub fn symbol(s: &str) -> *mut Self {
        let boxed_string = Box::new(s.to_string());
        let val = Value::boxed(Value {
            header: Header::new(ValueTag::Symbol),
            data: ValueData {
                ptr: Box::into_raw(boxed_string) as *mut u8,
            },
        });
        let ptr = val;
        crate::rc_debug::on_alloc(ptr, ValueTag::Symbol);
        ptr
    }

    /// Create a value wrapping a heap pointer
    /// An instant: `millis` since the epoch, held inline.
    pub fn inst(millis: i64) -> *mut Self {
        let out = Value::boxed(Value { header: Header::new(ValueTag::Inst), data: ValueData { long: millis } });
        crate::rc_debug::on_alloc(out, ValueTag::Inst);
        out
    }

    /// The milliseconds of an instant (caller ensures the tag is Inst).
    pub(crate) unsafe fn as_inst(&self) -> i64 {
        unsafe { self.data.long }
    }

    /// A UUID of `bits`.
    pub fn uuid(bits: u128) -> *mut Self {
        Self::from_ptr(ValueTag::Uuid, Box::into_raw(Box::new(bits)) as *mut u8)
    }

    /// The bits of a UUID (caller ensures the tag is Uuid).
    pub(crate) unsafe fn as_uuid(&self) -> u128 {
        unsafe { *(self.data.ptr as *const u128) }
    }

    pub fn from_ptr(tag: ValueTag, ptr: *mut u8) -> *mut Self {
        let val = Value::boxed(Value {
            header: Header::new(tag),
            data: ValueData { ptr },
        });
        let out = val;
        crate::rc_debug::on_alloc(out, tag);
        out
    }

    /// Get the Long value (unsafe - caller must ensure tag is Long)
    pub(crate) unsafe fn as_long(&self) -> i64 {
        check_boxed(self);
        unsafe { self.data.long }
    }

    /// The double a Double holds.
    ///
    /// # Safety
    ///
    /// The value is boxed (not a long held in its pointer) and its tag is
    /// Double.
    pub unsafe fn as_double(&self) -> f64 {
        check_boxed(self);
        unsafe { self.data.double }
    }

    /// Get the boolean value (unsafe - caller must ensure tag is Bool)
    pub(crate) unsafe fn as_bool(&self) -> bool {
        (unsafe { self.data.boolean }) != 0.0
    }

    /// Get the character value (unsafe - caller must ensure tag is Char).
    pub(crate) unsafe fn as_char(&self) -> char {
        char::from_u32(unsafe { self.data.character }).expect("Char Value contains a valid Unicode scalar")
    }

    /// The text a String holds, for as long as the value lives.
    ///
    /// # Safety
    ///
    /// The value is boxed (not a long held in its pointer) and its tag is
    /// String; the text must not be used after the value's last release.
    pub unsafe fn as_string(&self) -> &str {
        let ptr = unsafe { self.data.ptr } as *const String;
        unsafe { &*ptr }
    }

    /// Get the keyword value (unsafe - caller must ensure tag is Keyword)
    pub(crate) unsafe fn as_keyword(&self) -> &str {
        let ptr = unsafe { self.data.ptr } as *const String;
        unsafe { &*ptr }
    }

    /// Get the symbol value (unsafe - caller must ensure tag is Symbol)
    pub(crate) unsafe fn as_symbol(&self) -> &str {
        let ptr = unsafe { self.data.ptr } as *const String;
        unsafe { &*ptr }
    }

    /// Get the pointer value (unsafe - caller must ensure tag is not Number/Bool/Nil)
    pub(crate) unsafe fn as_ptr(&self) -> *mut u8 {
        check_boxed(self);
        unsafe { self.data.ptr }
    }

    /// Create an exception value wrapping a payload.
    pub(crate) fn exception(payload: *mut Value) -> *mut Self {
        unsafe {
            if !payload.is_null() {
                header_of(payload).retain();
            }
        }
        Self::from_ptr(ValueTag::Exception, payload as *mut u8)
    }

    /// Get the exception payload (unsafe - caller must ensure tag is Exception).
    pub(crate) unsafe fn as_exception_payload(&self) -> *mut Value {
        (unsafe { self.data.ptr }) as *mut Value
    }

    /// Create a function value from FunctionData pointer
    pub fn from_function(func_data: *mut crate::function::FunctionData) -> *mut Self {
        Self::from_ptr(ValueTag::Function, func_data as *mut u8)
    }

    /// Get the function data (unsafe - caller must ensure tag is Function)
    pub(crate) unsafe fn as_function(&self) -> *mut crate::function::FunctionData {
        (unsafe { self.data.ptr }) as *mut crate::function::FunctionData
    }

    /// Create a multi-arity function value from MultiArityFunctionData pointer
    pub fn from_multi_arity_function(func_data: *mut crate::function::MultiArityFunctionData) -> *mut Self {
        Self::from_ptr(ValueTag::MultiArityFunction, func_data as *mut u8)
    }

    /// Get the multi-arity function data (unsafe - caller must ensure tag is MultiArityFunction)
    pub(crate) unsafe fn as_multi_arity_function(&self) -> *mut crate::function::MultiArityFunctionData {
        (unsafe { self.data.ptr }) as *mut crate::function::MultiArityFunctionData
    }

    pub(crate) fn from_lazy_seq(cell: *mut crate::lazy_seq::LazySeqCell) -> *mut Self {
        Self::from_ptr(ValueTag::LazySeq, cell as *mut u8)
    }

    pub(crate) unsafe fn as_lazy_seq(&self) -> *mut crate::lazy_seq::LazySeqCell {
        (unsafe { self.data.ptr }) as *mut crate::lazy_seq::LazySeqCell
    }

    pub(crate) fn from_seq_node(node: *mut crate::seq_node::SeqNode) -> *mut Self {
        Self::from_ptr(ValueTag::SeqNode, node as *mut u8)
    }

    pub(crate) unsafe fn as_seq_node(&self) -> *mut crate::seq_node::SeqNode {
        (unsafe { self.data.ptr }) as *mut crate::seq_node::SeqNode
    }

    pub(crate) unsafe fn from_vector_seq(vector: *mut Self, offset: u64) -> *mut Self {
        let sequence = small(unsafe { crate::vector_seq::VectorSeq::new(vector, offset) });
        Self::from_ptr(ValueTag::VectorSeq, sequence as *mut u8)
    }

    pub(crate) unsafe fn as_vector_seq(&self) -> *mut crate::vector_seq::VectorSeq {
        (unsafe { self.data.ptr }) as *mut crate::vector_seq::VectorSeq
    }

    /// Create a var value from Var pointer
    pub(crate) fn from_var(var_ptr: *mut crate::var::Var) -> *mut Self {
        let value = Self::from_ptr(ValueTag::Var, var_ptr as *mut u8);
        if !var_ptr.is_null() {
            unsafe { (*var_ptr).set_value(value) };
        }
        value
    }

    /// Get the var pointer (unsafe - caller must ensure tag is Var)
    pub(crate) unsafe fn as_var(&self) -> *mut crate::var::Var {
        (unsafe { self.data.ptr }) as *mut crate::var::Var
    }

    /// Get tag
    #[inline]
    pub fn tag(&self) -> ValueTag {
        check_boxed(self);
        self.header.tag()
    }

    /// Get the header
    #[inline]
    pub fn header(&self) -> &Header {
        check_boxed(self);
        &self.header
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.header.tag() {
            ValueTag::Long => unsafe { write!(f, "Long({})", self.as_long()) },
            ValueTag::Double => unsafe { write!(f, "Double({})", self.as_double()) },
            ValueTag::Bool => unsafe { write!(f, "Bool({})", self.as_bool()) },
            ValueTag::Nil => write!(f, "Nil"),
            ValueTag::String => unsafe { write!(f, "String(\"{}\")", self.as_string()) },
            ValueTag::Char => unsafe { write!(f, "Char({:?})", self.as_char()) },
            ValueTag::Keyword => unsafe { write!(f, "Keyword(:{})", self.as_keyword()) },
            ValueTag::Exception => unsafe { write!(f, "Exception({:p})", self.as_exception_payload()) },
            _ => unsafe { write!(
                f,
                "{:?}({:p})",
                self.header.tag(),
                self.as_ptr()
            ) },
        }
    }
}

// FFI functions for LLVM-generated code

/// Increment reference count
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_retain(val: *mut Value) {
    if val.is_null() || is_immediate(val) {
        return;
    }
    crate::rc_debug::on_retain(val);
    unsafe {
        header_of(val).retain();
    }
}

/// Values on this thread whose last reference went while another value was
/// being freed. Freeing them waits for the outermost release, so freeing a
/// long chain (a realized lazy seq, a deep list) takes a constant amount of
/// stack, not one frame per link.
struct Freeing {
    active: std::cell::Cell<bool>,
    pending: std::cell::RefCell<Vec<*mut Value>>,
}

thread_local! {
    static FREEING: Freeing = const {
        Freeing { active: std::cell::Cell::new(false), pending: std::cell::RefCell::new(Vec::new()) }
    };
}

/// Decrement the reference count, and free the value once it reaches zero.
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_release(val: *mut Value) {
    if val.is_null() || is_immediate(val) || !crate::rc_debug::before_release(val) {
        return;
    }
    {
        if unsafe { header_of(val) }.tag() == ValueTag::Keyword {
            // Keywords are interned and live for the whole program.
            return;
        }
        if !unsafe { header_of(val) }.release() {
            return;
        }
        // A number, character or boolean holds no other value: with no
        // metadata or trace to drop, its box goes straight back, without
        // the queue that frees chains of values without recursing.
        if unsafe { matches!(header_of(val).tag(), ValueTag::Long | ValueTag::Double | ValueTag::Bool | ValueTag::Char) }
            && unsafe { header_of(val) }.has_only_number_flags()
        {
            crate::rc_debug::on_deallocate(val);
            unsafe { free_box(val) };
            return;
        }
    }
    FREEING.with(|freeing| {
        if freeing.active.replace(true) {
            freeing.pending.borrow_mut().push(val);
            return;
        }
        let mut next = Some(val);
        while let Some(value) = next {
            crate::rc_debug::on_deallocate(value);
            unsafe { deallocate_value(value) };
            next = freeing.pending.borrow_mut().pop();
        }
        freeing.active.set(false);
    });
}

/// Release each of `values`, as [`clorus_release`] does one.
pub(crate) fn release_all(values: impl IntoIterator<Item = *mut Value>) {
    for value in values {
        unsafe { clorus_release(value) };
    }
}


/// Get reference count (for debugging)
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention). `val` is null or a live value.
#[no_mangle]
pub unsafe extern "C" fn clorus_refcount(val: *const Value) -> u64 {
    if val.is_null() {
        return 0;
    }
    unsafe { header_of(val).refcount() }
}

/// Create a Value from i64 Long (for LLVM codegen)
#[no_mangle]
pub extern "C" fn clorus_value_long(n: i64) -> *mut Value {
    Value::long(n)
}

/// Create a Value from f64 Double (for LLVM codegen)
#[no_mangle]
pub extern "C" fn clorus_value_double(n: f64) -> *mut Value {
    Value::double(n)
}

/// Create a boolean Value (for LLVM codegen)
#[no_mangle]
pub extern "C" fn clorus_value_boolean(b: bool) -> *mut Value {
    Value::boolean(b)
}

/// Create an exception Value (for language-level throw/catch).
///
/// # Safety
///
/// `payload` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_exception(payload: *mut Value) -> *mut Value {
    Value::exception(payload)
}

/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_exception_payload(val: *mut Value) -> *mut Value {
    unsafe {
        if val.is_null() || header_of(val).tag() != ValueTag::Exception {
            return std::ptr::null_mut();
        }
        (*val).as_exception_payload()
    }
}

/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_exception(val: *mut Value) -> bool {
    unsafe {
        if val.is_null() {
            return false;
        }
        header_of(val).tag() == ValueTag::Exception
    }
}

/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_exception_i32(val: *mut Value) -> i32 {
    if unsafe { clorus_is_exception(val) } { 1 } else { 0 }
}

/// Called from AOT-generated `main` when the program's final result is an
/// uncaught exception (nothing in the whole call chain had a matching
/// try/catch). Prints the exception's payload to stderr and returns the
/// process exit code the generated `main` should return -- an uncaught
/// exception must never be indistinguishable from a normal successful
/// result, or from exit code 0.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_report_uncaught_exception(val: *mut Value) -> i32 {
    if !unsafe { clorus_is_exception(val) } {
        return 0;
    }
    unsafe { eprintln!("{}", crate::trace::report(val)); }
    1
}

/// Check if a Value is truthy (for if/when/etc.)
/// Returns 1 for truthy, 0 for falsy
/// Falsy values: nil, false. Everything else is truthy (matches Clojure
/// semantics -- 0, 0.0, "", and empty collections are all truthy).
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_truthy(val: *mut Value) -> i32 {
    if val.is_null() {
        return 0; // nil is falsy
    }
    unsafe {
        match header_of(val).tag() {
            ValueTag::Nil => 0, // nil is falsy
            ValueTag::Bool => {
                if (*val).as_bool() { 1 } else { 0 }
            }
            _ => 1, // Everything else is truthy (numbers, strings, vectors, functions, etc.)
        }
    }
}

/// Create a nil value (for LLVM codegen)
#[no_mangle]
pub extern "C" fn clorus_value_nil() -> *mut Value {
    Value::nil()
}

/// Create a character value from a Unicode scalar code point for LLVM codegen.
#[no_mangle]
pub extern "C" fn clorus_value_char(codepoint: i64) -> *mut Value {
    match u32::try_from(codepoint).ok().and_then(char::from_u32) {
        Some(ch) => Value::char(ch),
        None => Value::nil(),
    }
}

/// Create a bool value (for LLVM codegen)
#[no_mangle]
pub extern "C" fn clorus_value_bool(b: f64) -> *mut Value {
    Value::boolean(b != 0.0)
}

/// Extract i64 from Value (for LLVM codegen)
/// Returns 0 if the value is not a Long
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_long(val: *mut Value) -> i64 {
    if val.is_null() {
        return 0;
    }
    unsafe {
        if header_of(val).tag() == ValueTag::Long {
            long_of(val)
        } else {
            0
        }
    }
}

/// Extract f64 from Value (for LLVM codegen)
/// Returns 0.0 if the value is not a Double
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_double(val: *mut Value) -> f64 {
    if val.is_null() {
        return 0.0;
    }
    unsafe {
        if header_of(val).tag() == ValueTag::Double {
            (*val).as_double()
        } else {
            0.0
        }
    }
}

/// Extract numeric value as f64 (handles both Long and Double)
/// Returns 0.0 if the value is neither Long nor Double
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_number(val: *mut Value) -> f64 {
    if val.is_null() {
        return 0.0;
    }
    {
        match unsafe { header_of(val) }.tag() {
            ValueTag::Long => (unsafe { long_of(val) }) as f64,
            ValueTag::Double => unsafe { (*val).as_double() },
            ValueTag::BigInt | ValueTag::Ratio | ValueTag::Decimal => {
                let d = unsafe { crate::arithmetic::clorus_to_double(val) };
                let out = unsafe { (*d).as_double() };
                unsafe { clorus_release(d) };
                out
            }
            _ => 0.0,
        }
    }
}

/// Extract bool from Value (for REPL display)
/// Returns false if the value is not a boolean
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_bool(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        if header_of(val).tag() == ValueTag::Bool {
            (*val).as_bool()
        } else {
            false
        }
    }
}

/// A string literal's value, kept in `slot`, which compiled code has one
/// of for each literal it holds. A literal is a constant, as in Clojure:
/// its first evaluation finds or makes the one string with its text (Java
/// interns literals, so `(identical? "a" "a")`), and every later one reads
/// it from the slot. It is uncounted, as the shared small numbers are,
/// except in the memory-checking build: there the table of literals holds
/// a counted reference and each evaluation retains it, so a release too
/// many frees it while the table holds it, which that build reports.
///
/// # Safety
///
/// `slot` points to a slot that lives as long as the program and holds null or what this
/// export stored in it, as compiled code's literal slots do; `text` is a NUL-terminated
/// string.
#[no_mangle]
pub unsafe extern "C" fn clorus_string_literal(slot: *const std::sync::atomic::AtomicPtr<Value>, text: *const c_char) -> *mut Value {
    use std::sync::atomic::Ordering;
    let counted = cfg!(feature = "debug-rc");
    let slot = unsafe { &*slot };
    let mut literal = slot.load(Ordering::Acquire);
    if literal.is_null() {
        static INTERNED: std::sync::Mutex<Option<HashMap<String, usize>>> = std::sync::Mutex::new(None);
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        let mut interned = INTERNED.lock().unwrap_or_else(|e| e.into_inner());
        literal = *interned.get_or_insert_with(HashMap::new).entry(text.to_string()).or_insert_with(|| {
            let val = Value::string(&text);
            unsafe { make_permanent(val) };
            val as usize
        }) as *mut Value;
        slot.store(literal, Ordering::Release);
    }
    if counted {
        unsafe { clorus_retain(literal) };
    }
    literal
}

/// # Safety
///
/// `ptr` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_value_string(ptr: *const c_char) -> *mut Value {
    if ptr.is_null() {
        return Value::nil();
    }
    unsafe {
        let c_str = CStr::from_ptr(ptr);
        match c_str.to_str() {
            Ok(s) => Value::string(s),
            Err(_) => Value::nil(), // Return nil on invalid UTF-8
        }
    }
}

/// Extract a C string from Value (for LLVM codegen)
/// Returns a newly allocated C string that the caller must free with clorus_free_cstring
/// Returns null if the value is not a string
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_cstring(val: *mut Value) -> *mut c_char {
    if val.is_null() {
        return std::ptr::null_mut();
    }
    {
        if unsafe { header_of(val) }.tag() == ValueTag::String {
            let s = unsafe { (*val).as_string() };
            match CString::new(s) {
                Ok(c_str) => c_str.into_raw(),
                Err(_) => std::ptr::null_mut(),
            }
        } else {
            std::ptr::null_mut()
        }
    }
}

/// Free a C string returned by clorus_value_as_cstring
///
/// # Safety
///
/// `ptr` is null or a string `clorus_value_as_cstring` returned that has not been freed; it
/// is freed here.
#[no_mangle]
pub unsafe extern "C" fn clorus_free_cstring(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

/// Get metadata attached to a value.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_meta(val: *mut Value) -> *mut Value {
    value_meta_get(val)
}

/// `result`, a collection `from` was updated to (by conj, assoc, dissoc,
/// disj, pop or empty), with `from`'s metadata, as Clojure's persistent
/// collections keep theirs through an update. A result of another kind
/// (a seq's conj is a list) keeps none. Takes `result`; returns it, or the
/// value that replaces it.
/// A record is a map, in either form, as far as metadata carries.
fn map_kind(tag: ValueTag) -> ValueTag {
    if tag == ValueTag::Record { ValueTag::HashMap } else { tag }
}

pub(crate) fn keeping_meta(from: *mut Value, result: *mut Value) -> *mut Value {
    let carries = !from.is_null()
        && !result.is_null()
        && result != from
        && unsafe { header_of(from) }.has_metadata()
        && map_kind(unsafe { tag_of(result) }) == map_kind(unsafe { tag_of(from) });
    if !carries {
        return result;
    }
    let meta = unsafe { clorus_value_meta(from) };
    let with = unsafe { clorus_value_with_meta(result, meta) };
    unsafe { clorus_release(meta) };
    unsafe { clorus_release(result) };
    with
}

/// `(with-meta val meta)`: a new value equal to `val` whose metadata is `meta`.
///
/// # Safety
///
/// `val` and `meta` are live values (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_with_meta(val: *mut Value, meta: *mut Value) -> *mut Value {
    if val.is_null() {
        return std::ptr::null_mut();
    }

    // As Clojure's: a new value carries the metadata; `val` keeps its own.
    {
        let shared = match unsafe { crate::interfaces::type_of(val) }.iobj() {
            Some(iobj) => unsafe { iobj.share(val) },
            None => Err(crate::protocols::cast_error(val, "clojure.lang.IObj")),
        };
        match shared {
            Ok(copy) => {
                value_meta_set(copy, meta);
                copy
            }
            Err(exception) => exception,
        }
    }
}

/// Where value boxes come from: every number past the shared small ones and
/// every collection's handle is one, so a box is the object made most
/// often. Each thread takes boxes from its free list, else carves them in
/// order from a slab of its own, as a bump allocator does, so boxes made
/// together sit together in memory; a box is freed onto the list of the
/// thread that frees it. Free lists move whole, never walked: a list that
/// reaches a batch's size becomes the thread's spare, and a spare already
/// there goes to the shared depot, where a thread out of boxes takes one
/// before carving a new slab; a thread that ends hands over all it holds. Slabs are never returned to the system: the boxes in them are
/// reused, as a garbage-collected heap keeps its pages.
///
/// The reference-count checking build allocates each box from the system
/// instead, so a reused address cannot hide a release of a freed value.
mod boxes {
    use super::Value;
    use std::cell::Cell;
    use std::ptr::null_mut;
    use std::sync::Mutex;

    /// Boxes carved from one slab.
    const SLAB_BOXES: usize = 65536 / std::mem::size_of::<Value>();
    /// The boxes a free list holds before it moves whole: to the thread's
    /// spare, or to the depot.
    const BATCH: usize = 16384;

    /// A chain of free boxes, each holding the address of the next.
    struct Chain {
        head: *mut Value,
        len: usize,
    }

    // A chain's boxes belong to no thread while in the depot.
    unsafe impl Send for Chain {}

    static DEPOT: Mutex<Vec<Chain>> = Mutex::new(Vec::new());

    struct Heap {
        free: Cell<*mut Value>,
        len: Cell<usize>,
        /// A full chain of `BATCH` free boxes, or null.
        spare: Cell<*mut Value>,
        /// The rest of the current slab: the next box to carve, and its end.
        next: Cell<*mut Value>,
        end: Cell<*mut Value>,
    }

    impl Drop for Heap {
        fn drop(&mut self) {
            let mut depot = DEPOT.lock().unwrap_or_else(|e| e.into_inner());
            if self.len.get() > 0 {
                depot.push(Chain { head: self.free.get(), len: self.len.get() });
            }
            if !self.spare.get().is_null() {
                depot.push(Chain { head: self.spare.get(), len: BATCH });
            }
        }
    }

    thread_local! {
        static HEAP: Heap = const {
            Heap {
                free: Cell::new(null_mut()),
                len: Cell::new(0),
                spare: Cell::new(null_mut()),
                next: Cell::new(null_mut()),
                end: Cell::new(null_mut()),
            }
        };
    }

    unsafe fn link(box_: *mut Value) -> *mut *mut Value {
        box_ as *mut *mut Value
    }

    impl Heap {
        #[inline]
        unsafe fn take(&self) -> *mut Value {
            let head = self.free.get();
            if !head.is_null() {
                self.free.set(unsafe { *link(head) });
                self.len.set(self.len.get() - 1);
                return head;
            }
            unsafe { self.refill() }
        }

        #[cold]
        unsafe fn refill(&self) -> *mut Value {
            let spare = self.spare.replace(null_mut());
            if !spare.is_null() {
                self.free.set(spare);
                self.len.set(BATCH);
                return unsafe { self.take() };
            }
            if let Some(chain) = DEPOT.lock().unwrap_or_else(|e| e.into_inner()).pop() {
                self.free.set(chain.head);
                self.len.set(chain.len);
                return unsafe { self.take() };
            }
            if self.next.get() == self.end.get() {
                let layout = std::alloc::Layout::array::<Value>(SLAB_BOXES).expect("a slab's size fits");
                let slab = unsafe { std::alloc::alloc(layout) } as *mut Value;
                if slab.is_null() {
                    std::alloc::handle_alloc_error(layout);
                }
                self.next.set(slab);
                self.end.set(unsafe { slab.add(SLAB_BOXES) });
            }
            let box_ = self.next.get();
            self.next.set(unsafe { box_.add(1) });
            box_
        }

        #[inline]
        unsafe fn give(&self, box_: *mut Value) {
            unsafe { *link(box_) = self.free.get() };
            self.free.set(box_);
            let len = self.len.get() + 1;
            self.len.set(len);
            if len == BATCH {
                unsafe { self.retire_list() };
            }
        }

        /// The full free list becomes the spare; a spare already there
        /// goes to the depot.
        #[cold]
        unsafe fn retire_list(&self) {
            let full = self.free.replace(null_mut());
            self.len.set(0);
            let previous = self.spare.replace(full);
            if !previous.is_null() {
                DEPOT.lock().unwrap_or_else(|e| e.into_inner()).push(Chain { head: previous, len: BATCH });
            }
        }
    }

    /// A box for a value, uninitialized.
    #[inline]
    pub(super) fn alloc() -> *mut Value {
        let layout = std::alloc::Layout::new::<Value>();
        let ptr = if cfg!(feature = "debug-rc") {
            unsafe { std::alloc::alloc(layout) as *mut Value }
        } else {
            // A thread being torn down has no heap: its boxes come from,
            // and go back to, the system.
            HEAP.try_with(|heap| unsafe { heap.take() }).unwrap_or_else(|_| unsafe { std::alloc::alloc(layout) as *mut Value })
        };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        ptr
    }

    /// Free `val`'s box, whose contents are already freed.
    #[inline]
    pub(super) unsafe fn free(val: *mut Value) {
        if cfg!(feature = "debug-rc") {
            unsafe { std::alloc::dealloc(val as *mut u8, std::alloc::Layout::new::<Value>()) };
            return;
        }
        // During thread teardown the box joins the depot alone: it may be
        // part of a slab, so it never goes to the system allocator.
        if HEAP.try_with(|heap| unsafe { heap.give(val) }).is_err() {
            unsafe { *link(val) = null_mut() };
            DEPOT.lock().unwrap_or_else(|e| e.into_inner()).push(Chain { head: val, len: 1 });
        }
    }
}

impl Value {
    /// `value` in a box of its own.
    #[inline]
    fn boxed(value: Value) -> *mut Value {
        let ptr = boxes::alloc();
        unsafe { ptr.write(value) };
        ptr
    }
}

/// `value`, a runtime struct no larger than a value box (a seq's cons
/// cell, a cursor, a range), placed in a box of the value heap rather
/// than the system allocator's: these are made and freed at the rate
/// values are. Free it with `free_small`.
#[inline]
pub(crate) fn small<T>(value: T) -> *mut T {
    const {
        assert!(std::mem::size_of::<T>() <= std::mem::size_of::<Value>());
        assert!(std::mem::align_of::<T>() <= std::mem::align_of::<Value>());
    }
    let ptr = boxes::alloc() as *mut T;
    unsafe { ptr.write(value) };
    ptr
}

/// Drop and free what `small` made.
#[inline]
pub(crate) unsafe fn free_small<T>(ptr: *mut T) {
    unsafe { std::ptr::drop_in_place(ptr) };
    unsafe { boxes::free(ptr as *mut Value) };
}

/// Free the box of `val`, whose contents are already freed.
#[inline]
unsafe fn free_box(val: *mut Value) {
    unsafe { boxes::free(val) };
}

/// Deallocate a value and its contents
unsafe fn deallocate_value(val: *mut Value) {
    value_meta_clear(val);
    crate::trace::forget(val);

    match unsafe { header_of(val) }.tag() {
        ValueTag::Long | ValueTag::Double | ValueTag::Bool | ValueTag::Nil | ValueTag::Char | ValueTag::Inst => {
            // Just free the Value itself
            unsafe { free_box(val) };
        }
        ValueTag::List => {
            // Release persistent list wrapper and free Value.
            // NOTE: ValueTag::List stores `*mut PersistentList`, not `*mut ListNode`.
            // Dropping PersistentList will release the head node chain via Drop.
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::list::PersistentList;
            if !ptr.is_null() {
                drop(unsafe { Box::from_raw(ptr) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::Vector => {
            // Release vector and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::vector::PersistentVector;
            if !ptr.is_null() {
                unsafe { crate::vector::release_vector(ptr) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::String => {
            // Free the String and the Value
            let ptr = unsafe { (*val).as_ptr() } as *mut String;
            if !ptr.is_null() {
                drop(unsafe { Box::from_raw(ptr) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::HashMap => {
            // Release hash map and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::map::ClorusHashMap;
            if !ptr.is_null() {
                unsafe { crate::map::release_map(ptr) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::Record => {
            unsafe { crate::record::free((*val).as_ptr() as *mut crate::record::Record) };
            unsafe { free_box(val) };
        }
        ValueTag::HashSet => {
            // Release hash set and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::set::ClorusHashSet;
            if !ptr.is_null() {
                unsafe { crate::set::release_set(ptr) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::Atom => {
            // Release atom and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::atom::ClorusAtom;
            if !ptr.is_null() {
                unsafe { crate::atom::release_atom(ptr) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::Ref => {
            // Release ref and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::ref_type::ClorusRef;
            if !ptr.is_null() {
                drop(unsafe { Box::from_raw(ptr) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::Agent => {
            // Release agent and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::agent::ClorusAgent;
            if !ptr.is_null() {
                drop(unsafe { Box::from_raw(ptr) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::Channel => {
            // Release channel and free Value
            let ptr = unsafe { (*val).as_ptr() } as *mut crate::channel::ClorusChannel;
            if !ptr.is_null() {
                drop(unsafe { Box::from_raw(ptr) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::Keyword => {
            // Interned value: intentionally leaked for process lifetime.
            // Avoid freeing interned pointers referenced by global tables.
        }
        ValueTag::Symbol => {
            // An interned symbol is never freed: the intern table holds a
            // reference of its own. Any other (one with metadata, say) is.
            let name = unsafe { (*val).as_ptr() } as *mut String;
            if !name.is_null() {
                drop(unsafe { Box::from_raw(name) });
            }
            unsafe { free_box(val) };
        }
        ValueTag::Function => {
            // Release function data
            let func_data = unsafe { (*val).as_function() };
            if !func_data.is_null() {
                // Release captured environment values
                let env_size = unsafe { (*func_data).env_size() };
                if env_size > 0 {
                    let env_ptr = unsafe { func_data.offset(1) } as *const *mut Value;
                    for i in 0..env_size {
                        let env_val = unsafe { *env_ptr.offset(i as isize) };
                        if !env_val.is_null() {
                            unsafe { clorus_release(env_val) };
                        }
                    }
                }
                // Free the function data
                let func_data_size = std::mem::size_of::<crate::function::FunctionData>();
                let env_data_size = (env_size as usize) * std::mem::size_of::<*mut Value>();
                let total_size = func_data_size + env_data_size;
                let layout = unsafe { std::alloc::Layout::from_size_align_unchecked(total_size, 8) };
                unsafe { std::alloc::dealloc(func_data as *mut u8, layout) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::MultiArityFunction => {
            // Release multi-arity function data
            let multi_func_data = unsafe { (*val).as_multi_arity_function() };
            if !multi_func_data.is_null() {
                let arity_count = unsafe { (*multi_func_data).arity_count };
                let env_size = unsafe { (*multi_func_data).env_size };

                // Release captured environment values (after arity variants)
                if env_size > 0 {
                    let variants_ptr = unsafe { multi_func_data.offset(1) } as *const crate::function::ArityVariant;
                    let env_ptr = unsafe { variants_ptr.offset(arity_count as isize) } as *const *mut Value;
                    for i in 0..env_size {
                        let env_val = unsafe { *env_ptr.offset(i as isize) };
                        if !env_val.is_null() {
                            unsafe { clorus_release(env_val) };
                        }
                    }
                }

                // Free the multi-arity function data
                let header_size = std::mem::size_of::<crate::function::MultiArityFunctionData>();
                let variants_size = (arity_count as usize) * std::mem::size_of::<crate::function::ArityVariant>();
                let env_data_size = (env_size as usize) * std::mem::size_of::<*mut Value>();
                let total_size = header_size + variants_size + env_data_size;
                let layout = unsafe { std::alloc::Layout::from_size_align_unchecked(total_size, 8) };
                unsafe { std::alloc::dealloc(multi_func_data as *mut u8, layout) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::Var => {
            // Release var and free Value
            let var_ptr = unsafe { (*val).as_var() };
            if !var_ptr.is_null() {
                unsafe { crate::var::free_var(var_ptr) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::Namespace => {
            unsafe { crate::namespace::release_namespace_value(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Writer => {
            unsafe { crate::writer::release_writer_value(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Transient => {
            unsafe { crate::transient::release_transient_value(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Array => {
            unsafe { crate::array::release_array_value(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Regex => {
            unsafe { crate::regex::release_pattern((*val).as_ptr() as *mut crate::regex::Pattern) };
            unsafe { free_box(val) };
        }
        ValueTag::Uuid => {
            drop(unsafe { Box::from_raw((*val).as_ptr() as *mut u128) });
            unsafe { free_box(val) };
        }
        ValueTag::BigInt | ValueTag::Ratio => {
            unsafe { crate::bignum::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Decimal => {
            unsafe { crate::decimal::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Reader => {
            unsafe { crate::input::release_reader_value(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Host => {
            unsafe { crate::host::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Deferred => {
            unsafe { crate::deferred::release_deferred((*val).as_ptr() as *mut crate::deferred::Deferred) };
            unsafe { free_box(val) };
        }
        ValueTag::Exception => {
            let payload = unsafe { (*val).as_exception_payload() };
            if !payload.is_null() {
                unsafe { clorus_release(payload) };
            }
            unsafe { free_box(val) };
        }
        ValueTag::LazySeq => {
            let cell = unsafe { (*val).as_lazy_seq() };
            if !cell.is_null() { drop(unsafe { Box::from_raw(cell) }); }
            unsafe { free_box(val) };
        }
        ValueTag::SeqNode => {
            let node = unsafe { (*val).as_seq_node() };
            if !node.is_null() { unsafe { free_small(node) }; }
            unsafe { free_box(val) };
        }
        ValueTag::Range => {
            unsafe { crate::range::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::NativeSeq => {
            unsafe { crate::native_seq::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::Chunk | ValueTag::ChunkBuffer | ValueTag::ChunkedCons => {
            unsafe { crate::chunk::release(val) };
            unsafe { free_box(val) };
        }
        ValueTag::VectorSeq => {
            let sequence = unsafe { (*val).as_vector_seq() };
            if !sequence.is_null() { unsafe { free_small(sequence) }; }
            unsafe { free_box(val) };
        }
    }
}

// ============================================================================
// Type Predicates
// ============================================================================

/// Check if value is a number (a long, double, BigInt or ratio)
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_number(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        let tag = header_of(val).tag();
        matches!(tag, ValueTag::Long | ValueTag::Double | ValueTag::BigInt | ValueTag::Ratio | ValueTag::Decimal)
    }
}

/// `(int? x)`: a fixed-precision integer, Clojure's Long, Integer, Short
/// or Byte. All are longs here (a narrowed one is a long marked with its
/// box), so the tag says it.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_fixed_integer(val: *mut Value) -> *mut Value {
    Value::boolean(!val.is_null() && unsafe { tag_of(val) } == ValueTag::Long)
}

/// `(integer? x)`: a fixed-precision integer or a BigInt.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_integer(val: *mut Value) -> *mut Value {
    Value::boolean(!val.is_null() && matches!(unsafe { tag_of(val) }, ValueTag::Long | ValueTag::BigInt))
}

/// Check if value is a character.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_char(val: *mut Value) -> bool {
    !val.is_null() && unsafe { header_of(val).tag() == ValueTag::Char }
}

/// Check if value is a vector
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_vector(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::Vector
    }
}

/// Check if value is a list
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_list(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::List
    }
}

/// Check if value is a map
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_map(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        if header_of(val).tag() == ValueTag::Record {
            return true;
        }
        if header_of(val).tag() != ValueTag::HashMap {
            return false;
        }
        // A deftype or reify instance keeps its fields in a map, but is not one.
        let map = (*val).as_ptr() as *mut crate::map::ClorusHashMap;
        (*map).type_info().is_none_or(|t| t.kind == crate::map::TypeKind::Record)
    }
}

/// Check if value is a set
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_set(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::HashSet
    }
}

/// Check if value is a symbol
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_symbol(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::Symbol
    }
}

/// Check if value is nil
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_nil(val: *mut Value) -> bool {
    if val.is_null() {
        return true;
    }
    unsafe {
        header_of(val).tag() == ValueTag::Nil
    }
}

/// Check if value is a boolean
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_bool(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::Bool
    }
}

/// Check if a value is a sequence (a list, lazy sequence, or sequence step).
/// In Clojure, `seq?` remains false for vectors and other collections.
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_seq(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    // A built-in seq, or a type implementing ISeq, as Clojure's seq? asks.
    unsafe { header_of(val).tag().is_seq() || crate::interfaces::type_of(val).iseq().is_some() }
}

/// `(coll? x)`: is `x` a persistent collection (Clojure's
/// `IPersistentCollection`): a list, vector, map, set or seq.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_coll(val: *mut Value) -> bool {
    unsafe { crate::interfaces::type_of(val).collection().is_some() }
}

/// Check if value is a function
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_fn(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        let tag = header_of(val).tag();
        tag == ValueTag::Function || tag == ValueTag::MultiArityFunction
    }
}

/// `(var? x)`. Borrows its argument.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_q(val: *mut Value) -> *mut Value {
    Value::boolean(unsafe { clorus_is_var(val) })
}

/// Check if value is a Var
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_var(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }
    unsafe {
        header_of(val).tag() == ValueTag::Var
    }
}

#[inline]
fn bool_to_i32(b: bool) -> i32 {
    if b { 1 } else { 0 }
}

/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_number_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_number(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_char_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_char(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_vector_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_vector(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_list_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_list(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_map_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_map(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_set_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_set(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_symbol_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_symbol(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_nil_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_nil(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_bool_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_bool(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_seq_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_seq(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_coll_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_coll(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_fn_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_fn(val) }) }
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_var_i32(val: *mut Value) -> i32 { bool_to_i32(unsafe { clorus_is_var(val) }) }

/// Compare two values for equality
/// Returns 1 (true) if equal, 0 (false) if not equal
/// Handles all value types properly:
/// - Keywords: pointer equality (since they're interned)
/// - Strings: string content comparison
/// - Numbers: equal when the same kind and value ((= 1 1.0) is false)
/// - Booleans: boolean comparison
/// - Nil: both must be nil
/// - Other types: pointer equality for now
///
/// Equality comparison, boxed as a Value (parity with clorus_lt/clorus_gt/etc,
/// which all return a boxed Value rather than a raw bool). Used wherever `=`
/// needs to be treated uniformly with the other comparison operators, e.g.
/// wrapping it as a first-class function value.
///
/// # Safety
///
/// `left` and `right` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_eq(left: *mut Value, right: *mut Value) -> *mut Value {
    Value::boolean(unsafe { clorus_equals(left, right) })
}

/// # Safety
///
/// `left` and `right` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_equals(left: *mut Value, right: *mut Value) -> bool {
    // Handle null pointers
    if left.is_null() && right.is_null() {
        return true; // Both nil
    }
    if left.is_null() || right.is_null() {
        return false; // One is nil, other is not
    }
    if left == right {
        // Apart from being a useful fast path, this keeps an identity
        // comparison of the same unbounded lazy sequence from traversing it.
        return true;
    }

    {
        let left_tag = unsafe { header_of(left) }.tag();
        let right_tag = unsafe { header_of(right) }.tag();

        // A record in its own layout equals its map form.
        if left_tag == ValueTag::Record || right_tag == ValueTag::Record {
            return unsafe { crate::record::equals(left, right) };
        }

        // Different kinds are not equal. As Clojure, that includes a long
        // and a double ((= 1 1.0) is false; `==` compares numerically).
        if left_tag != right_tag {
            match (left_tag, right_tag) {
                // Clojure's sequential equality is structural across every
                // sequence representation. `SeqNode` and `LazySeq` must use
                // the same relation as vectors and persistent lists so they
                // remain valid map/set keys when finite.
                _ if is_sequential_tag(left_tag) && is_sequential_tag(right_tag) => {
                    return unsafe { sequential_equals(left, right) };
                }
                // As Clojure, a long and a BigInt are one kind of number.
                (ValueTag::Long, ValueTag::BigInt) | (ValueTag::BigInt, ValueTag::Long) => {
                    return unsafe { crate::bignum::integers_equal(left, right) };
                }
                _ => return false,
            }
        }

        // Same type - compare based on type
        match left_tag {
            ValueTag::Nil => true, // Both are nil

            ValueTag::Bool => (unsafe { (*left).as_bool() }) == unsafe { (*right).as_bool() },

            ValueTag::Long => (unsafe { long_of(left) }) == unsafe { long_of(right) },

            // As Clojure: numerically, so NaN equals nothing (a NaN is equal
            // to itself only as the same value, above) and 0.0 equals -0.0.
            ValueTag::Double => (unsafe { (*left).as_double() }) == unsafe { (*right).as_double() },

            // Every keyword is interned (`intern_keyword` alone makes them),
            // so two keyword values are equal only when they are the same
            // one, compared above, as Clojure's keywords are.
            ValueTag::Keyword => false,

            ValueTag::String => {
                let left_str = unsafe { (*left).as_string() };
                let right_str = unsafe { (*right).as_string() };
                left_str == right_str
            }

            ValueTag::Char => (unsafe { (*left).as_char() }) == unsafe { (*right).as_char() },

            ValueTag::BigInt => (unsafe { crate::bignum::as_bigint(left) }) == unsafe { crate::bignum::as_bigint(right) },
            ValueTag::Ratio => (unsafe { crate::bignum::as_ratio(left) }) == unsafe { crate::bignum::as_ratio(right) },
            // By value, whatever the scales ((= 1.0M 1.00M)), as Clojure's.
            ValueTag::Decimal => {
                (unsafe { crate::decimal::as_decimal(left) }).compare(unsafe { crate::decimal::as_decimal(right) }) == std::cmp::Ordering::Equal
            }

            ValueTag::Symbol => {
                let left_sym = unsafe { (*left).as_symbol() };
                let right_sym = unsafe { (*right).as_symbol() };
                left_sym == right_sym
            }

            ValueTag::Vector
            | ValueTag::List
            | ValueTag::SeqNode
            | ValueTag::LazySeq
            | ValueTag::VectorSeq
            | ValueTag::Range
            | ValueTag::ChunkedCons
            | ValueTag::NativeSeq => unsafe { sequential_equals(left, right) },
            ValueTag::Record => unsafe { crate::record::equals(left, right) },
            ValueTag::HashMap => {
                let left_ptr = unsafe { (*left).as_ptr() } as *mut crate::map::ClorusHashMap;
                let right_ptr = unsafe { (*right).as_ptr() } as *mut crate::map::ClorusHashMap;
                // Records equal only records of the same type; deftype and
                // reify instances only themselves (checked above).
                match (unsafe { (*left_ptr).type_info() }, unsafe { (*right_ptr).type_info() }) {
                    (None, None) => {}
                    (Some(l), Some(r))
                        if l.kind == crate::map::TypeKind::Record && r.kind == l.kind && l.name == r.name => {}
                    _ => return false,
                }
                if unsafe { (*left_ptr).count() } != unsafe { (*right_ptr).count() } {
                    return false;
                }
                for (key, value) in unsafe { (*left_ptr).entries_iter() } {
                    match unsafe { (*right_ptr).get_entry(key) } {
                        Some(other_val) => {
                            if !unsafe { clorus_equals(value, other_val) } {
                                return false;
                            }
                        }
                        None => return false,
                    }
                }
                true
            }
            ValueTag::HashSet => {
                let left_ptr = unsafe { (*left).as_ptr() } as *mut crate::set::ClorusHashSet;
                let right_ptr = unsafe { (*right).as_ptr() } as *mut crate::set::ClorusHashSet;
                if unsafe { (*left_ptr).count() } != unsafe { (*right_ptr).count() } {
                    return false;
                }
                for value in unsafe { (*left_ptr).values() }.iter() {
                    if !unsafe { (*right_ptr).contains(*value) } {
                        return false;
                    }
                }
                true
            }

            ValueTag::Atom | ValueTag::Ref | ValueTag::Agent | ValueTag::Channel |
            ValueTag::Function | ValueTag::MultiArityFunction | ValueTag::Var |
            ValueTag::Exception | ValueTag::Regex
            | ValueTag::Namespace | ValueTag::Writer | ValueTag::Transient
            | ValueTag::Array | ValueTag::Reader | ValueTag::Chunk | ValueTag::ChunkBuffer => {
                (unsafe { (*left).as_ptr() }) == unsafe { (*right).as_ptr() }
            }

            // The value itself: a promise's copy carrying metadata shares
            // its state, but is another object, as Clojure's reify copy is.
            ValueTag::Deferred => left == right,

            // As the object's class's equals.
            ValueTag::Host => unsafe { crate::host::equal(left, right) },

            // As Java's UUID and Date: by value.
            ValueTag::Uuid => (unsafe { (*left).as_uuid() }) == unsafe { (*right).as_uuid() },
            ValueTag::Inst => (unsafe { (*left).as_inst() }) == unsafe { (*right).as_inst() },
        }
    }
}

fn is_sequential_tag(tag: ValueTag) -> bool {
    tag == ValueTag::Vector || tag.is_seq()
}

/// Exact structural equality across all sequence representations.
///
/// This intentionally has no artificial element limit: a limit would make
/// equality non-transitive and invalidate map/set lookup. Comparing two
/// distinct unbounded equal sequences therefore has Clojure's natural
/// non-termination behavior, but iteration remains stack-safe.
unsafe fn sequential_equals(left: *mut Value, right: *mut Value) -> bool {
    let mut left_current = unsafe { crate::collections::clorus_seq(left) };
    let mut right_current = unsafe { crate::collections::clorus_seq(right) };

    loop {
        if unsafe { crate::value::clorus_is_exception(left_current) }
            || unsafe { crate::value::clorus_is_exception(right_current) }
        {
            unsafe { clorus_release(left_current) };
            unsafe { clorus_release(right_current) };
            return false;
        }

        let left_empty = left_current.is_null() || unsafe { tag_of(left_current) } == ValueTag::Nil;
        let right_empty = right_current.is_null() || unsafe { tag_of(right_current) } == ValueTag::Nil;
        if left_empty || right_empty {
            if !left_current.is_null() {
                unsafe { clorus_release(left_current) };
            }
            if !right_current.is_null() {
                unsafe { clorus_release(right_current) };
            }
            return left_empty == right_empty;
        }

        let left_elem = unsafe { crate::collections::clorus_first(left_current) };
        let right_elem = unsafe { crate::collections::clorus_first(right_current) };
        let equal = unsafe { clorus_equals(left_elem, right_elem) };
        unsafe { clorus_release(left_elem) };
        unsafe { clorus_release(right_elem) };
        if !equal {
            unsafe { clorus_release(left_current) };
            unsafe { clorus_release(right_current) };
            return false;
        }

        let left_rest = unsafe { crate::collections::clorus_rest(left_current) };
        let right_rest = unsafe { crate::collections::clorus_rest(right_current) };
        unsafe { clorus_release(left_current) };
        unsafe { clorus_release(right_current) };
        left_current = unsafe { crate::collections::clorus_seq(left_rest) };
        right_current = unsafe { crate::collections::clorus_seq(right_rest) };
        unsafe { clorus_release(left_rest) };
        unsafe { clorus_release(right_rest) };
    }
}

/// Create a symbol value from a C string pointer
/// Used for map destructuring with :syms
///
/// # Safety
///
/// `name_ptr` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_symbol(name_ptr: *const std::os::raw::c_char) -> *mut Value {
    if name_ptr.is_null() {
        return Value::nil();
    }
    let name = unsafe { CStr::from_ptr(name_ptr).to_string_lossy().to_string() };
    crate::symbol::intern_symbol(&name)
}

/// The number the next `gensym` will have.
pub fn next_gensym_id() -> u64 {
    GENSYM_SEQ.load(Ordering::Relaxed)
}

/// Make the next `gensym` number at least `id`, as running what a cached
/// load skipped (macroexpansions) would have. Never goes back, so no name
/// is made twice.
pub fn skip_gensym_ids_to(id: u64) {
    GENSYM_SEQ.fetch_max(id, Ordering::Relaxed);
}

/// `(gensym prefix)`: a new symbol, `prefix` followed by a number no
/// other gensym has, as Clojure's; `prefix_ptr` null is `G__`.
///
/// # Safety
///
/// `prefix_ptr` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_gensym(prefix_ptr: *const std::os::raw::c_char) -> *mut Value {
    let prefix = if prefix_ptr.is_null() {
        "G__".to_string()
    } else {
        unsafe { CStr::from_ptr(prefix_ptr).to_string_lossy().to_string() }
    };
    let n = GENSYM_SEQ.fetch_add(1, Ordering::Relaxed);
    let sym = format!("{prefix}{n}");
    let c = CString::new(sym).expect("gensym should never contain NUL");
    unsafe { clorus_symbol(c.as_ptr()) }
}

/// Clojure's `identical?`: the same object. Values that Clojure keeps as
/// one object per value (nil, booleans, characters, keywords, and the long
/// a program sees as a literal) are identical when they are equal; every
/// other value only to itself.
pub(crate) unsafe fn identical(a: *mut Value, b: *mut Value) -> bool {
    if a == b {
        return true;
    }
    if a.is_null() || b.is_null() {
        return false;
    }
    let scalar = |v: *mut Value| {
        unsafe { matches!(tag_of(v), ValueTag::Nil | ValueTag::Bool | ValueTag::Long | ValueTag::Char | ValueTag::Keyword) }
    };
    scalar(a) && scalar(b) && unsafe { clorus_equals(a, b) }
}

/// Drop one reference from `refcount`; true when it was the last, and the
/// caller now frees what it counts. Every refcounted thing in the runtime
/// (values, list, vector, map and set nodes) releases through this. As in
/// `Arc::drop`, the decrement is `Release` and the last owner then
/// synchronizes with every earlier decrement, so other threads' writes
/// happen before the free. An `Acquire` load does that as a fence would,
/// and ThreadSanitizer understands it (it does not model fences; `Arc`
/// makes the same choice).
#[inline]
pub fn last_reference(refcount: &AtomicU64) -> bool {
    if refcount.fetch_sub(1, Ordering::Release) != 1 {
        return false;
    }
    refcount.load(Ordering::Acquire);
    true
}

/// `(identical? a b)`. Borrows both arguments.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_identical(a: *mut Value, b: *mut Value) -> *mut Value {
    Value::boolean(unsafe { identical(a, b) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_long_value() {
        // A long in 63 bits is held in its pointer: never counted or freed.
        let held = Value::long(1 << 40);
        unsafe {
            assert!(is_immediate(held));
            assert_eq!(tag_of(held), ValueTag::Long);
            assert_eq!(long_of(held), 1 << 40);
            assert_eq!(header_of(held).refcount(), shared::UNCOUNTED);
        }
        unsafe { clorus_release(held) };
        // One that needs all 64 bits is boxed, and counted as any value.
        for n in [i64::MAX, i64::MIN, IMMEDIATE_MAX + 1, IMMEDIATE_MIN - 1] {
            let boxed = Value::long(n);
            unsafe {
                assert!(!is_immediate(boxed));
                assert_eq!(tag_of(boxed), ValueTag::Long);
                assert_eq!(long_of(boxed), n);
                assert_eq!(header_of(boxed).refcount(), 1);
            }
            unsafe { clorus_release(boxed) };
        }
        // The edges of what a pointer holds read back exactly.
        for n in [IMMEDIATE_MAX, IMMEDIATE_MIN, -1, 0, 1] {
            let held = Value::long(n);
            unsafe {
                assert!(is_immediate(held));
                assert_eq!(long_of(held), n);
            }
        }
    }

    /// A long that fits is held in its pointer, in every build (a
    /// `debug-rc` one too): equal longs are the same pointer, and retains
    /// and releases leave them alone. One that does not fit is a box.
    #[test]
    fn longs_that_fit_are_held_in_their_pointer() {
        for n in [7, 0, -128, 1024, IMMEDIATE_MIN, IMMEDIATE_MAX] {
            let (a, b) = (Value::long(n), Value::long(n));
            assert!(is_immediate(a), "{n}");
            assert_eq!(a, b, "{n}");
            unsafe {
                assert_eq!(tag_of(a), ValueTag::Long);
                assert_eq!(long_of(a), n);
                clorus_retain(a);
                for value in [a, a, b] {
                    clorus_release(value);
                }
                assert_eq!(long_of(a), n, "a held long is not freed");
            }
        }
        for n in [IMMEDIATE_MAX + 1, IMMEDIATE_MIN - 1, i64::MAX, i64::MIN] {
            let boxed = Value::long(n);
            assert!(!is_immediate(boxed), "{n}");
            unsafe {
                assert_eq!(long_of(boxed), n);
                assert_eq!(header_of(boxed).refcount(), 1);
                clorus_release(boxed);
            }
        }
    }

    /// nil and the booleans are shared by the whole program, as the JVM
    /// shares Clojure's: one value each, which retains and releases leave
    /// alone. A `debug-rc` build allocates each as any other value, so its
    /// checks cover them: there two are equal values, not one.
    #[test]
    fn nil_and_booleans_are_shared_but_where_counted() {
        for (a, b) in [(Value::nil(), Value::nil()), (Value::boolean(true), Value::boolean(true)), (Value::boolean(false), Value::boolean(false))] {
            unsafe {
                assert_eq!(header_of(a).tag(), header_of(b).tag());
                assert_eq!(a == b, !cfg!(feature = "debug-rc"));
                clorus_retain(a);
                for value in [a, a, b] {
                    clorus_release(value);
                }
            }
        }
    }

    #[test]
    fn test_double_value() {
        let val = Value::double(2.5);
        unsafe {
            assert_eq!(header_of(val).tag(), ValueTag::Double);
            assert_eq!((*val).as_double(), 2.5);
            assert_eq!(header_of(val).refcount(), 1);
        }
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_character_value() {
        let val = Value::char('λ');
        unsafe {
            assert_eq!(header_of(val).tag(), ValueTag::Char);
            assert_eq!((*val).as_char(), 'λ');
            assert!(clorus_is_char(val));
        }
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_number_value() {
        // Backward compatibility test - still works with Double
        let val = Value::double(42.0);
        unsafe {
            assert_eq!(header_of(val).tag(), ValueTag::Double);
            assert_eq!((*val).as_double(), 42.0);
            assert_eq!(header_of(val).refcount(), 1);
        }
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_refcounting() {
        let val = Value::double(2.5);

        // Initial refcount
        assert_eq!(unsafe { header_of(val).refcount() }, 1);

        // Retain
        unsafe { clorus_retain(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 2);

        unsafe { clorus_retain(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 3);

        // Release
        unsafe { clorus_release(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 2);

        unsafe { clorus_release(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 1);

        // Final release (will deallocate)
        unsafe { clorus_release(val) };
        // Value is now freed - can't check refcount
    }

    #[test]
    fn test_boolean() {
        let val_true = Value::boolean(true);
        let val_false = Value::boolean(false);

        unsafe {
            assert_eq!(header_of(val_true).tag(), ValueTag::Bool);
            assert!((*val_true).as_bool());

            assert_eq!(header_of(val_false).tag(), ValueTag::Bool);
            assert!(!(*val_false).as_bool());

        }
        unsafe { clorus_release(val_true) };
        unsafe { clorus_release(val_false) };
    }

    #[test]
    fn test_string_value() {
        let val = Value::string("Hello, Clorus!");
        unsafe {
            assert_eq!(header_of(val).tag(), ValueTag::String);
            assert_eq!((*val).as_string(), "Hello, Clorus!");
            assert_eq!(header_of(val).refcount(), 1);
        }
        // Clean up - will call deallocate_value which handles String
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_string_ffi() {
        use std::ffi::CString;

        let c_str = CString::new("Test string").unwrap();
        let val = unsafe { clorus_value_string(c_str.as_ptr()) };

        unsafe {
            assert_eq!(header_of(val).tag(), ValueTag::String);
            assert_eq!((*val).as_string(), "Test string");
        }

        // Extract as C string
        let extracted = unsafe { clorus_value_as_cstring(val) };
        assert!(!extracted.is_null());

        unsafe {
            let extracted_str = CStr::from_ptr(extracted);
            assert_eq!(extracted_str.to_str().unwrap(), "Test string");
        }

        // Clean up
        unsafe { clorus_free_cstring(extracted) };
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_string_refcounting() {
        let val = Value::string("Refcounted string");

        // Initial refcount
        assert_eq!(unsafe { header_of(val).refcount() }, 1);

        // Retain
        unsafe { clorus_retain(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 2);

        // Release
        unsafe { clorus_release(val) };
        assert_eq!(unsafe { header_of(val).refcount() }, 1);

        // Final release (will deallocate)
        unsafe { clorus_release(val) };
    }

    #[test]
    fn test_vector_structural_equals_and_hash() {
        let vec1 = crate::vector::clorus_vector_empty();
        let vec2 = crate::vector::clorus_vector_empty();

        let v1 = Value::long(1);
        let v2 = Value::long(2);

        let vec1 = unsafe { crate::vector::clorus_vector_conj(vec1, v1) };
        let vec1 = unsafe { crate::vector::clorus_vector_conj(vec1, v2) };

        let v1b = Value::long(1);
        let v2b = Value::long(2);

        let vec2 = unsafe { crate::vector::clorus_vector_conj(vec2, v1b) };
        let vec2 = unsafe { crate::vector::clorus_vector_conj(vec2, v2b) };

        assert!(unsafe { clorus_equals(vec1, vec2) });
        assert_eq!(unsafe { crate::hash::clorus_hash(vec1) }, unsafe { crate::hash::clorus_hash(vec2) });

        unsafe { clorus_release(vec1) };
        unsafe { clorus_release(vec2) };
        unsafe { clorus_release(v1) };
        unsafe { clorus_release(v2) };
        unsafe { clorus_release(v1b) };
        unsafe { clorus_release(v2b) };
    }

    #[test]
    fn test_vector_and_list_share_sequential_equality_and_hash() {
        let vector = crate::vector::clorus_vector_empty();
        let one = Value::long(1);
        let two = Value::long(2);
        let vector = unsafe { crate::vector::clorus_vector_conj(vector, one) };
        let vector = unsafe { crate::vector::clorus_vector_conj(vector, two) };
        let list = unsafe { crate::list::clorus_vector_to_list(vector) };

        assert!(unsafe { clorus_equals(vector, list) });
        assert!(unsafe { clorus_equals(list, vector) });
        assert_eq!(unsafe { crate::hash::clorus_hash(vector) }, unsafe { crate::hash::clorus_hash(list) });

        unsafe { clorus_release(vector) };
        unsafe { clorus_release(list) };
        unsafe { clorus_release(one) };
        unsafe { clorus_release(two) };
    }

    #[test]
    fn test_general_sequence_step_shares_sequential_equality_and_hash() {
        let vector = crate::vector::clorus_vector_empty();
        let one = Value::long(1);
        let two = Value::long(2);
        let vector = unsafe { crate::vector::clorus_vector_conj(vector, one) };
        let vector = unsafe { crate::vector::clorus_vector_conj(vector, two) };

        let empty = Value::nil();
        let second = unsafe { crate::seq_node::clorus_seq_cons(two, empty) };
        unsafe { clorus_release(empty) };
        let sequence = unsafe { crate::seq_node::clorus_seq_cons(one, second) };
        unsafe { clorus_release(second) };

        assert!(unsafe { clorus_equals(vector, sequence) });
        assert!(unsafe { clorus_equals(sequence, vector) });
        assert_eq!(unsafe { crate::hash::clorus_hash(vector) }, unsafe { crate::hash::clorus_hash(sequence) });

        unsafe { clorus_release(vector) };
        unsafe { clorus_release(sequence) };
        unsafe { clorus_release(one) };
        unsafe { clorus_release(two) };
    }

    #[test]
    fn test_map_structural_equals_and_hash() {
        let map1 = crate::map::clorus_map_empty();
        let map2 = crate::map::clorus_map_empty();

        let k1 = Value::string("a");
        let v1 = Value::long(1);
        let k2 = Value::string("b");
        let v2 = Value::long(2);

        let map1 = unsafe { crate::map::clorus_map_assoc(map1, k1, v1) };
        let map1 = unsafe { crate::map::clorus_map_assoc(map1, k2, v2) };

        let k1b = Value::string("a");
        let v1b = Value::long(1);
        let k2b = Value::string("b");
        let v2b = Value::long(2);

        let map2 = unsafe { crate::map::clorus_map_assoc(map2, k1b, v1b) };
        let map2 = unsafe { crate::map::clorus_map_assoc(map2, k2b, v2b) };

        assert!(unsafe { clorus_equals(map1, map2) });
        assert_eq!(unsafe { crate::hash::clorus_hash(map1) }, unsafe { crate::hash::clorus_hash(map2) });

        unsafe { clorus_release(map1) };
        unsafe { clorus_release(map2) };
        unsafe { clorus_release(k1) };
        unsafe { clorus_release(v1) };
        unsafe { clorus_release(k2) };
        unsafe { clorus_release(v2) };
        unsafe { clorus_release(k1b) };
        unsafe { clorus_release(v1b) };
        unsafe { clorus_release(k2b) };
        unsafe { clorus_release(v2b) };
    }
}
