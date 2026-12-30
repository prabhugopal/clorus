//! The table of C functions the runtime hands a bridge library, its version,
//! and finding the newest library's adapter.

use crate::*;

/// The version of [`Api`] and [`HandleClass`] this crate is built for. A
/// bridge library and the runtime that loads it must agree on it.
pub const ABI_VERSION: u32 = 15;

/// A Clorus value: a pointer the runtime gave out. What it points to is
/// the runtime's business.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RawValue(pub *mut c_void);

/// What kind of value a value is, as far as conversions need to know.
#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Nil = 0,
    Bool = 1,
    Long = 2,
    Double = 3,
    String = 4,
    Char = 5,
    Keyword = 6,
    Symbol = 7,
    Vector = 8,
    Map = 9,
    Set = 10,
    /// A list or any other seq.
    Seq = 11,
    Exception = 12,
    /// A Rust value a bridge library made (see [`HandleClass`]).
    Handle = 13,
    /// A BigInt, Ratio or BigDecimal.
    OtherNumber = 14,
    /// Anything else: a function, an atom, a record...
    Other = 15,
    /// An array, as Java's that Clojure uses (`byte-array`, `long-array`,
    /// `into-array`): walked, as a collection, item by item.
    Array = 16,
}

impl Kind {
    pub(crate) fn from_raw(raw: u32) -> Kind {
        match raw {
            0 => Kind::Nil,
            1 => Kind::Bool,
            2 => Kind::Long,
            3 => Kind::Double,
            4 => Kind::String,
            5 => Kind::Char,
            6 => Kind::Keyword,
            7 => Kind::Symbol,
            8 => Kind::Vector,
            9 => Kind::Map,
            10 => Kind::Set,
            11 => Kind::Seq,
            12 => Kind::Exception,
            13 => Kind::Handle,
            14 => Kind::OtherNumber,
            16 => Kind::Array,
            _ => Kind::Other,
        }
    }
}

/// The kinds of error an adapter raises, as the runtime's error kinds name
/// them (`ex-kind`).
#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    /// A value of the wrong type for the Rust parameter.
    Cast = 0,
    /// A number that does not fit the Rust type.
    IllegalArgument = 1,
    /// An `Err` the Rust function returned, or a panic.
    Runtime = 2,
    /// nil where Rust wants a value.
    Nil = 3,
    /// The call was made on a thread the value does not allow.
    IllegalState = 4,
}

/// Called with each item of a collection (borrowed); returns false to stop.
pub type ItemFn = unsafe extern "C" fn(context: *mut c_void, item: RawValue) -> bool;
/// Called with each entry of a map (borrowed); returns false to stop.
pub type EntryFn = unsafe extern "C" fn(context: *mut c_void, key: RawValue, value: RawValue) -> bool;
/// Receives text a handle's class writes.
pub type WriteFn = unsafe extern "C" fn(context: *mut c_void, text: *const u8, len: usize);
/// A method of a Rust type, as `(.name handle args…)` calls it: the handle
/// and the arguments (as many as the method was registered taking)
/// borrowed, the result owned.
pub type MethodFn = unsafe extern "C" fn(receiver: RawValue, args: *const RawValue) -> RawValue;

/// The runtime's functions, as a bridge library calls them. Values passed
/// in are borrowed unless a function says it takes them; values returned
/// are owned by the caller.
#[repr(C)]
pub struct Api {
    pub abi_version: u32,
    pub size: u32,
    pub nil: unsafe extern "C" fn() -> RawValue,
    pub retain: unsafe extern "C" fn(RawValue),
    pub release: unsafe extern "C" fn(RawValue),
    pub kind: unsafe extern "C" fn(RawValue) -> u32,
    pub truthy: unsafe extern "C" fn(RawValue) -> bool,
    pub boolean: unsafe extern "C" fn(bool) -> RawValue,
    pub long: unsafe extern "C" fn(i64) -> RawValue,
    /// The long a Long holds; false for any other value.
    pub long_of: unsafe extern "C" fn(RawValue, *mut i64) -> bool,
    /// An integer from its decimal digits (`-` first when negative): a long
    /// when it fits, a BigInt when not.
    pub integer: unsafe extern "C" fn(*const u8, usize) -> RawValue,
    /// An integer's decimal digits, a string, for a Long or BigInt; nil for
    /// any other value.
    pub integer_text_of: unsafe extern "C" fn(RawValue) -> RawValue,
    pub double: unsafe extern "C" fn(f64) -> RawValue,
    /// The number any number is, as a double (a long, a BigInt, a Ratio...);
    /// false for a value that is no number.
    pub double_of: unsafe extern "C" fn(RawValue, *mut f64) -> bool,
    pub character: unsafe extern "C" fn(u32) -> RawValue,
    pub char_of: unsafe extern "C" fn(RawValue, *mut u32) -> bool,
    pub string: unsafe extern "C" fn(*const u8, usize) -> RawValue,
    /// A string's UTF-8 text, valid while the string is; null for any other
    /// value.
    pub string_of: unsafe extern "C" fn(RawValue, *mut usize) -> *const u8,
    pub keyword: unsafe extern "C" fn(*const u8, usize) -> RawValue,
    pub symbol: unsafe extern "C" fn(*const u8, usize) -> RawValue,
    /// A keyword's or symbol's name, with its namespace (`ns/name`); null
    /// for any other value.
    pub name_of: unsafe extern "C" fn(RawValue, *mut usize) -> *const u8,
    /// A vector of `len` items, taken.
    pub vector: unsafe extern "C" fn(*const RawValue, usize) -> RawValue,
    /// A list of `len` items, taken.
    pub list: unsafe extern "C" fn(*const RawValue, usize) -> RawValue,
    /// A set of `len` items, taken.
    pub set: unsafe extern "C" fn(*const RawValue, usize) -> RawValue,
    /// A map of `len` keys and values, taken.
    pub map: unsafe extern "C" fn(*const RawValue, *const RawValue, usize) -> RawValue,
    /// Calls `f` with each item of a seqable value, realizing it; returns
    /// null, or the exception raised (owned).
    pub each_item: unsafe extern "C" fn(RawValue, *mut c_void, ItemFn) -> RawValue,
    /// Calls `f` with each entry of a map; returns null, or the exception
    /// raised (owned).
    pub each_entry: unsafe extern "C" fn(RawValue, *mut c_void, EntryFn) -> RawValue,
    /// An exception of `kind` saying the message, with `data` (taken; nil
    /// for none).
    pub exception: unsafe extern "C" fn(u32, *const u8, usize, RawValue) -> RawValue,
    /// How the runtime describes a value in an error: `5 (a long)`.
    pub describe: unsafe extern "C" fn(RawValue) -> RawValue,
    /// A handle holding `object`, of `class`.
    pub handle: unsafe extern "C" fn(*mut c_void, *const HandleClass) -> RawValue,
    /// The object a handle holds when its class has the type key given;
    /// null for any other value.
    pub handle_of: unsafe extern "C" fn(RawValue, u64) -> *mut c_void,
    /// Make `(.name handle args…)` on a handle of the type with the key
    /// given, taking `arity` arguments, call the function given. `name` is
    /// as the program writes it, and static.
    pub add_method: unsafe extern "C" fn(type_key: u64, name: *const u8, name_len: usize, arity: usize, f: MethodFn),
    /// What a step of a Rust iterator returns when it has no more items
    /// (see [`clojure::Step`]): a value of its own, never an item.
    pub end: unsafe extern "C" fn() -> RawValue,
    /// Whether a value can be called as a function: a function, or what
    /// Clojure calls as one (a keyword, a map, a set...).
    pub callable: unsafe extern "C" fn(RawValue) -> bool,
    /// Call `f` with `n` arguments, borrowed: its result, or the exception
    /// it raised.
    pub call: unsafe extern "C" fn(f: RawValue, args: *const RawValue, n: usize) -> RawValue,
    /// The names of the methods a value's own type (a `reify`'s, a
    /// `deftype`'s) defines of the protocol named, a vector of strings; nil
    /// for a value whose type defines none.
    pub own_methods: unsafe extern "C" fn(RawValue, protocol: *const u8, len: usize) -> RawValue,
    /// Call protocol method `key` (`protocol/method`) with `n` arguments,
    /// borrowed, the first the value it dispatches on: its result, or the
    /// exception it raised.
    pub invoke: unsafe extern "C" fn(key: *const u8, len: usize, args: *const RawValue, n: usize) -> RawValue,
    /// A new Clorus future, not done: what an async Rust call returns.
    pub future_pending: unsafe extern "C" fn() -> RawValue,
    /// Complete a future of `future_pending` with `value` (borrowed), or the
    /// exception it is, which its `deref` then rethrows.
    pub future_complete: unsafe extern "C" fn(future: RawValue, value: RawValue),
    /// A Clorus function of `arity` arguments, each call of it a call of
    /// `frame` with them (borrowed) and their count: what a Rust function
    /// is as a value.
    pub function_new: unsafe extern "C" fn(frame: FrameFn, arity: i32) -> RawValue,
    /// Register what stops a pending future's work when `future-cancel`
    /// cancels it; the runtime releases it however the future ends.
    pub future_on_cancel: unsafe extern "C" fn(future: RawValue, hook: CancelHook),
    /// The value `value` stands for once it is ready: a Clorus future's or
    /// promise's, waited for (an exception if it threw or was cancelled),
    /// anything else itself. New, owned.
    pub ready: unsafe extern "C" fn(value: RawValue) -> RawValue,
    /// A Rust value as Clorus data (its type's `clojure.datafy/datafy`, a
    /// map for a struct), or the value itself when its type has none. New,
    /// owned; an exception if making the data raised.
    pub datafy: unsafe extern "C" fn(value: RawValue) -> RawValue,
    /// How many bridge libraries this process has loaded: one loaded since
    /// a library was is newer than it (see [`newer`]).
    pub generation: &'static AtomicU64,
    /// The adapter named `symbol` in the newest bridge library loaded, or
    /// null when there is none.
    pub newest: unsafe extern "C" fn(symbol: *const u8, len: usize) -> *const c_void,
    /// What Clorus prints for an exception no code catches: its message,
    /// where it was raised and the functions it passed through. A new
    /// string.
    pub report: unsafe extern "C" fn(exception: RawValue) -> RawValue,
    /// Run `job(data)` on the runtime's cached pool, where `future` and
    /// `send-off` run: an idle thread, or a new one when none is.
    pub run_detached: unsafe extern "C" fn(job: unsafe extern "C" fn(data: *mut c_void), data: *mut c_void),
    /// A primitive array's elements, when it holds `element`s (an
    /// [`ArrayElement`]), and through `len` how many: laid out as Rust lays
    /// out a slice of them, live while the array is, never moving. An array
    /// is not synchronized, as Java's is not: no one else may write it while
    /// they are read. Null for any other value.
    pub array_data: unsafe extern "C" fn(value: RawValue, element: u32, len: *mut usize) -> *mut c_void,
    /// A buffer's (`rust/buffer`) identity, elements and element type,
    /// through `info`; false for any other value. Its elements are read
    /// or written only under a borrow (`buffer_borrow`).
    pub buffer_info: unsafe extern "C" fn(value: RawValue, info: *mut BufferInfo) -> bool,
    /// Borrow a buffer's elements, exclusively (as `&mut`) or shared, for
    /// this thread: a [`BufferBorrow`]. A conflict with a borrow this
    /// thread holds sets `error` to the exception saying so (owned); one
    /// another thread holds is waited for when `wait`, else `Busy`.
    pub buffer_borrow: unsafe extern "C" fn(value: RawValue, exclusive: bool, wait: bool, error: *mut RawValue) -> u32,
    /// End a borrow `buffer_borrow` gave this thread.
    pub buffer_release: unsafe extern "C" fn(value: RawValue, exclusive: bool),
}

/// A buffer, as [`Api::buffer_info`] describes it.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BufferInfo {
    /// Which buffer it is: the same for every value of it, and the order
    /// borrows of several are taken in.
    pub id: usize,
    /// Its elements, laid out as Rust lays out a slice of them; never moving.
    pub data: *mut c_void,
    pub len: usize,
    /// An [`ArrayElement`].
    pub element: u32,
}

/// What [`Api::buffer_borrow`] did.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferBorrow {
    Borrowed = 0,
    /// A borrow this thread holds conflicts: the error says which.
    Conflict = 1,
    /// Another thread's borrow conflicts, and the caller would not wait.
    Busy = 2,
}

/// The element types of Java's primitive arrays, as [`Api::array_data`]
/// names them: each laid out as the Rust type beside it.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayElement {
    /// `bool`
    Boolean = 0,
    /// `i8`: Java's bytes are signed.
    Byte = 1,
    /// `char`
    Char = 2,
    /// `i16`
    Short = 3,
    /// `i32`
    Int = 4,
    /// `i64`
    Long = 5,
    /// `f32`
    Float = 6,
    /// `f64`
    Double = 7,
}

/// Run `job` on the runtime's cached pool (see [`Api::run_detached`]), as
/// Clojure runs a `future`: a thread left idle by an earlier job, or a new
/// one. A panic ends the job alone.
pub fn run_detached(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    unsafe extern "C" fn run(data: *mut c_void) {
        // SAFETY: made below, run once.
        let job = unsafe { Box::from_raw(data as *mut Job) };
        // Never unwinding into the runtime.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
    let job: Box<Job> = Box::new(Box::new(job));
    // SAFETY: `run` takes the job back once.
    unsafe { (api().run_detached)(run, Box::into_raw(job) as *mut c_void) }
}

/// What stops a pending future's work: `call` when it is cancelled, then
/// `drop` (only `drop` when it is not), each given `data`.
#[repr(C)]
pub struct CancelHook {
    pub call: unsafe extern "C" fn(data: *mut c_void),
    pub drop: unsafe extern "C" fn(data: *mut c_void),
    pub data: *mut c_void,
}

/// A Rust function as a Clorus function calls it: the arguments (borrowed),
/// how many, and an environment it does not use; the result owned.
pub type FrameFn = unsafe extern "C" fn(args: *const RawValue, n: i32, env: *mut c_void) -> RawValue;

/// A Clorus function of `arity` arguments calling `frame`: a Rust function
/// as a value.
pub fn function(frame: FrameFn, arity: usize) -> RawValue {
    // SAFETY: the runtime makes a new function, owned by the caller.
    unsafe { (api().function_new)(frame, arity as i32) }
}

/// A Rust type whose values Clorus holds as handles: how the runtime
/// drops, prints, compares and hashes one. One static per type in a
/// bridge library.
#[repr(C)]
pub struct HandleClass {
    pub abi_version: u32,
    /// Identifies the Rust type: equal for the same type in every bridge
    /// built by the same compiler.
    pub type_key: u64,
    /// The type's path, as Rust names it (`uuid::Uuid`).
    pub name: *const u8,
    pub name_len: usize,
    pub drop: unsafe extern "C" fn(*mut c_void),
    /// Writes the object's `Display`; None when it has none.
    pub display: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, WriteFn)>,
    /// Writes the object's `Debug`; None when it has none.
    pub debug: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, WriteFn)>,
    /// `PartialEq` with another object of the type.
    pub eq: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool>,
    /// `Hash`.
    pub hash: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    /// `PartialOrd` with another object of the type: -1, 0, 1, or 2 when
    /// they are unordered.
    pub compare: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
}

// A class is static data: its name points at a static string.
unsafe impl Sync for HandleClass {}
unsafe impl Send for HandleClass {}

pub(crate) static API: AtomicPtr<Api> = AtomicPtr::new(std::ptr::null_mut());

/// Install the runtime's table, when the bridge library is loaded. Returns
/// false, installing nothing, when the table is of another ABI version.
///
/// # Safety
/// `api` lives as long as the process.
pub unsafe fn install(api: *const Api) -> bool {
    if api.is_null() || unsafe { (*api).abi_version } != ABI_VERSION || (unsafe { (*api).size } as usize) < std::mem::size_of::<Api>() {
        return false;
    }
    API.store(api as *mut Api, Ordering::Release);
    true
}

/// The generation a bridge library being loaded is of: the one it becomes
/// once the runtime makes it the newest, after its init accepts the
/// runtime (see the runtime's `loaded_bridge`). Each library keeps its own
/// (`CLORUS_LOADED_AT`, which [`forward!`] reads), as every library of a
/// process shares this crate.
pub fn next_generation() -> u64 {
    api().generation.load(Ordering::Acquire) + 1
}

/// The adapter named `symbol` in a bridge library loaded after this one, if
/// one was: a session rebuilds its bridge as the program grows (a new
/// reify of a trait, say), and code compiled before calls this library's
/// adapters by name, so each forwards to the newest's, which knows all
/// this one does and more, as a call through a redefined var reaches the
/// new definition. One atomic read when none was loaded since.
#[inline]
pub fn newer(loaded_at: &AtomicU64, symbol: &str) -> Option<*const c_void> {
    let api = api();
    if api.generation.load(Ordering::Acquire) == loaded_at.load(Ordering::Relaxed) {
        return None;
    }
    let adapter = unsafe { (api.newest)(symbol.as_ptr(), symbol.len()) };
    (!adapter.is_null()).then_some(adapter)
}

/// The first statement of every adapter: forwards the call, as [`newer`]
/// says, to the newest library's adapter of the same name.
// `crate::CLORUS_LOADED_AT` is meant to name the calling crate: each
// generated bridge library defines its own, so it cannot be `$crate`.
#[allow(clippy::crate_in_macro_def)]
#[macro_export]
macro_rules! forward {
    ($symbol:literal $(, $arg:ident)*) => {
        // `CLORUS_LOADED_AT`: the generation of the library the adapter is
        // in, which defines it (see `next_generation`).
        if let Some(newer) = $crate::newer(&crate::CLORUS_LOADED_AT, $symbol) {
            let newer: unsafe extern "C" fn($($crate::forward!(@raw $arg)),*) -> $crate::RawValue = unsafe { ::std::mem::transmute(newer) };
            return unsafe { newer($($arg),*) };
        }
    };
    (@raw $arg:ident) => { $crate::RawValue };
}

/// The runtime's table.
#[inline]
pub fn api() -> &'static Api {
    let api = API.load(Ordering::Acquire);
    assert!(!api.is_null(), "clorus-interop: the runtime's table is not installed");
    unsafe { &*api }
}
