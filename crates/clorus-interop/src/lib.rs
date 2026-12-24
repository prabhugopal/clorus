//! The boundary between Clorus values and Rust.
//!
//! Clorus calls a Rust crate through adapters: small Rust functions it
//! generates for each kind of call a program makes (`(Uuid/new_v4)`,
//! `(.to_string id)`), compiled by `rustc` into one bridge library. An
//! adapter takes Clorus values, converts them to the Rust types the call
//! wants, calls it, and converts what it returns back. Every conversion
//! goes through this crate, and this crate reaches the runtime only through
//! [`Api`], a table of C functions the runtime hands the bridge library
//! when it loads it. So an adapter never depends on how the runtime lays
//! out a value, and the runtime can change that layout without breaking
//! any compiled bridge: [`ABI_VERSION`] says which table it expects.
//!
//! Conversions follow Clojure's own: a Rust number is a Clojure number, a
//! `String` a string, a `Vec` a vector, a `HashMap` a map, `None` is nil,
//! an `Err` is an exception thrown, and a panic is an exception too. Any
//! other Rust value is a handle: a Clorus value holding it, which prints,
//! compares and hashes as its type's `Display`, `PartialEq` and `Hash` do,
//! and is dropped when Clorus releases it.
//!
//! Ownership at the boundary: an adapter borrows its arguments and returns
//! a value it owns, as the runtime's own functions do.

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::hash::{BuildHasher, Hash, Hasher};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::cell::UnsafeCell;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

/// The version of [`Api`] and [`HandleClass`] this crate is built for. A
/// bridge library and the runtime that loads it must agree on it.
pub const ABI_VERSION: u32 = 12;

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
}

impl Kind {
    fn from_raw(raw: u32) -> Kind {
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

static API: AtomicPtr<Api> = AtomicPtr::new(std::ptr::null_mut());

/// Install the runtime's table, when the bridge library is loaded. Returns
/// false, installing nothing, when the table is of another ABI version.
///
/// # Safety
/// `api` lives as long as the process.
pub unsafe fn install(api: *const Api) -> bool {
    if api.is_null() || (*api).abi_version != ABI_VERSION || ((*api).size as usize) < std::mem::size_of::<Api>() {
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

/// An owned Clorus value: released when dropped.
#[derive(Debug)]
pub struct Owned(RawValue);

impl Owned {
    /// Take ownership of `raw`.
    ///
    /// # Safety
    /// The caller owns a reference to `raw`.
    pub unsafe fn from_raw(raw: RawValue) -> Self {
        Owned(raw)
    }

    /// Give the reference back, to return it to Clorus.
    pub fn into_raw(self) -> RawValue {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    pub fn borrow(&self) -> Value<'_> {
        Value { raw: self.0, _owner: PhantomData }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (api().release)(self.0) }
    }
}

impl Clone for Owned {
    fn clone(&self) -> Self {
        unsafe { (api().retain)(self.0) };
        Owned(self.0)
    }
}

/// A borrowed Clorus value, valid for `'a`.
#[derive(Clone, Copy, Debug)]
pub struct Value<'a> {
    raw: RawValue,
    _owner: PhantomData<&'a ()>,
}

impl<'a> Value<'a> {
    /// Borrow `raw`.
    ///
    /// # Safety
    /// `raw` is a live value for `'a`.
    pub unsafe fn from_raw(raw: RawValue) -> Self {
        Value { raw, _owner: PhantomData }
    }

    pub fn raw(self) -> RawValue {
        self.raw
    }

    pub fn kind(self) -> Kind {
        Kind::from_raw(unsafe { (api().kind)(self.raw) })
    }

    pub fn is_nil(self) -> bool {
        self.kind() == Kind::Nil
    }

    /// A reference of its own.
    pub fn to_owned(self) -> Owned {
        unsafe { (api().retain)(self.raw) };
        Owned(self.raw)
    }

    /// The string's text, borrowed from it.
    pub fn as_str(self) -> Option<&'a str> {
        let mut len = 0;
        let text = unsafe { (api().string_of)(self.raw, &mut len) };
        (!text.is_null()).then(|| unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(text, len)) })
    }

    /// How the runtime describes it in an error: `5 (a long)`.
    pub fn describe(self) -> String {
        let text = unsafe { Owned::from_raw((api().describe)(self.raw)) };
        text.borrow().as_str().unwrap_or("a value").to_string()
    }

    /// Each item of a seqable value, borrowed, in order.
    pub fn each_item(self, mut f: impl FnMut(Value<'_>) -> Result<(), Error>) -> Result<(), Error> {
        struct Context<'f> {
            f: &'f mut dyn FnMut(Value<'_>) -> Result<(), Error>,
            error: Option<Error>,
        }
        unsafe extern "C" fn each(context: *mut c_void, item: RawValue) -> bool {
            let context = &mut *(context as *mut Context);
            match (context.f)(Value::from_raw(item)) {
                Ok(()) => true,
                Err(e) => {
                    context.error = Some(e);
                    false
                }
            }
        }
        let mut context = Context { f: &mut f, error: None };
        let raised = unsafe { (api().each_item)(self.raw, &mut context as *mut Context as *mut c_void, each) };
        if !raised.0.is_null() {
            return Err(Error::Raised(unsafe { Owned::from_raw(raised) }));
        }
        context.error.map_or(Ok(()), Err)
    }

    /// Each entry of a map, borrowed.
    pub fn each_entry(self, mut f: impl FnMut(Value<'_>, Value<'_>) -> Result<(), Error>) -> Result<(), Error> {
        struct Context<'f> {
            f: &'f mut dyn FnMut(Value<'_>, Value<'_>) -> Result<(), Error>,
            error: Option<Error>,
        }
        unsafe extern "C" fn each(context: *mut c_void, key: RawValue, value: RawValue) -> bool {
            let context = &mut *(context as *mut Context);
            match (context.f)(Value::from_raw(key), Value::from_raw(value)) {
                Ok(()) => true,
                Err(e) => {
                    context.error = Some(e);
                    false
                }
            }
        }
        if self.kind() != Kind::Map {
            return Err(Error::expected("a map", self));
        }
        let mut context = Context { f: &mut f, error: None };
        let raised = unsafe { (api().each_entry)(self.raw, &mut context as *mut Context as *mut c_void, each) };
        if !raised.0.is_null() {
            return Err(Error::Raised(unsafe { Owned::from_raw(raised) }));
        }
        context.error.map_or(Ok(()), Err)
    }
}

/// The key of an `Err`'s exception data holding the error value.
pub const RUST_ERROR: &str = "rust/error";

/// Why a conversion or call failed: an exception for Clorus to throw.
#[derive(Debug)]
pub enum Error {
    /// An error of `kind`, saying `message`.
    New { kind: ErrorKind, message: String },
    /// An exception Clorus raised (realizing a lazy seq, say), to rethrow.
    Raised(Owned),
    /// An `Err` a Rust call returned: an exception saying its `Display`,
    /// whose data holds the error as a Clorus value, under `:rust/error`
    /// (as `rust/try` gives it).
    Returned { message: String, error: Owned },
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error::New { kind, message: message.into() }
    }

    /// `value` is not what a parameter takes.
    pub fn expected(what: &str, value: Value<'_>) -> Self {
        let kind = if value.is_nil() { ErrorKind::Nil } else { ErrorKind::Cast };
        Error::new(kind, format!("expected {what}, got {}", value.describe()))
    }

    /// The `Err` a Rust call returned: `error` is it, as a Clorus value.
    pub fn returned(message: String, error: Owned) -> Self {
        Error::Returned { message, error }
    }

    /// The exception value, owned.
    pub fn into_exception(self) -> RawValue {
        match self {
            Error::Raised(exception) => exception.into_raw(),
            Error::New { kind, message } => unsafe {
                let nil = (api().nil)();
                (api().exception)(kind as u32, message.as_ptr(), message.len(), nil)
            },
            Error::Returned { message, error } => unsafe {
                let key = (api().keyword)(RUST_ERROR.as_ptr(), RUST_ERROR.len());
                let data = (api().map)(&key, &error.into_raw(), 1);
                (api().exception)(ErrorKind::Runtime as u32, message.as_ptr(), message.len(), data)
            },
        }
    }
}

/// A Rust value from a Clorus value, as a parameter of type `Self` takes
/// it. `'a` is how long the value is borrowed for: a `&'a str` borrows the
/// string's own text.
pub trait FromClorus<'a>: Sized {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error>;
}

/// A Clorus value from a Rust value, as a function returning `Self` gives
/// it back.
pub trait IntoClorus {
    fn into_clorus(self) -> Result<Owned, Error>;
}

fn owned(raw: RawValue) -> Result<Owned, Error> {
    Ok(unsafe { Owned::from_raw(raw) })
}

// --- Numbers --------------------------------------------------------------

fn long_of(value: Value<'_>) -> Option<i64> {
    let mut n = 0;
    unsafe { (api().long_of)(value.raw, &mut n) }.then_some(n)
}

/// An integer value's digits: for one too large for a long.
fn integer_text(value: Value<'_>) -> Option<String> {
    let text = unsafe { Owned::from_raw((api().integer_text_of)(value.raw)) };
    text.borrow().as_str().map(str::to_string)
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'a> FromClorus<'a> for $t {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                let what = concat!("an integer (", stringify!($t), ")");
                let fits = |text: String| -> Result<$t, Error> {
                    text.parse::<$t>().map_err(|_| Error::new(
                        ErrorKind::IllegalArgument,
                        format!("{text} does not fit in {}", stringify!($t)),
                    ))
                };
                match long_of(value) {
                    Some(n) => <$t>::try_from(n).map_err(|_| Error::new(
                        ErrorKind::IllegalArgument,
                        format!("{n} does not fit in {}", stringify!($t)),
                    )),
                    None => fits(integer_text(value).ok_or_else(|| Error::expected(what, value))?),
                }
            }
        }
        impl IntoClorus for $t {
            /// A long, or a BigInt when it does not fit in one, as Clojure
            /// reads an integer literal.
            fn into_clorus(self) -> Result<Owned, Error> {
                match i64::try_from(self) {
                    Ok(n) => owned(unsafe { (api().long)(n) }),
                    Err(_) => {
                        let text = self.to_string();
                        owned(unsafe { (api().integer)(text.as_ptr(), text.len()) })
                    }
                }
            }
        }
    )*};
}
integers!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, i128, u128);

macro_rules! floats {
    ($($t:ty),*) => {$(
        impl<'a> FromClorus<'a> for $t {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                let mut d = 0.0;
                if unsafe { (api().double_of)(value.raw, &mut d) } {
                    Ok(d as $t)
                } else {
                    Err(Error::expected("a number", value))
                }
            }
        }
        impl IntoClorus for $t {
            fn into_clorus(self) -> Result<Owned, Error> {
                owned(unsafe { (api().double)(self as f64) })
            }
        }
    )*};
}
floats!(f32, f64);

impl<'a> FromClorus<'a> for bool {
    /// Clojure's truth: nil and false are false, anything else true.
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        Ok(unsafe { (api().truthy)(value.raw) })
    }
}

impl IntoClorus for bool {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().boolean)(self) })
    }
}

impl<'a> FromClorus<'a> for char {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        let mut c = 0;
        if unsafe { (api().char_of)(value.raw, &mut c) } {
            char::from_u32(c).ok_or_else(|| Error::expected("a char", value))
        } else {
            Err(Error::expected("a char", value))
        }
    }
}

impl IntoClorus for char {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().character)(self as u32) })
    }
}

impl IntoClorus for () {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().nil)() })
    }
}

// --- Text ------------------------------------------------------------------

impl<'a> FromClorus<'a> for &'a str {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        value.as_str().ok_or_else(|| Error::expected("a string", value))
    }
}

impl<'a> FromClorus<'a> for String {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        <&str>::from_clorus(value).map(str::to_string)
    }
}

impl IntoClorus for &str {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().string)(self.as_ptr(), self.len()) })
    }
}

impl IntoClorus for String {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.as_str().into_clorus()
    }
}

impl IntoClorus for &String {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.as_str().into_clorus()
    }
}

impl IntoClorus for std::borrow::Cow<'_, str> {
    fn into_clorus(self) -> Result<Owned, Error> {
        (&*self).into_clorus()
    }
}

/// A keyword, for Rust code that returns one: `Keyword("ok".into())`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keyword(pub String);

impl IntoClorus for Keyword {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().keyword)(self.0.as_ptr(), self.0.len()) })
    }
}

impl<'a> FromClorus<'a> for Keyword {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        if value.kind() != Kind::Keyword {
            return Err(Error::expected("a keyword", value));
        }
        let mut len = 0;
        let name = unsafe { (api().name_of)(value.raw, &mut len) };
        let name = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, len)) };
        Ok(Keyword(name.to_string()))
    }
}

// --- Optional values and results -------------------------------------------

impl<'a, T: FromClorus<'a>> FromClorus<'a> for Option<T> {
    /// nil is None, as Clojure's nil is no value.
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        if value.is_nil() {
            Ok(None)
        } else {
            T::from_clorus(value).map(Some)
        }
    }
}

impl<T: IntoClorus> IntoClorus for Option<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {
            Some(value) => value.into_clorus(),
            None => owned(unsafe { (api().nil)() }),
        }
    }
}

impl<T: IntoClorus, E: std::fmt::Display> IntoClorus for Result<T, E> {
    /// `Ok` is its value; `Err` is an exception thrown, saying the error.
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {
            Ok(value) => value.into_clorus(),
            Err(e) => Err(Error::new(ErrorKind::Runtime, e.to_string())),
        }
    }
}

// --- Collections -------------------------------------------------------------

fn collect<'a, T: FromClorus<'a>>(value: Value<'a>, what: &str) -> Result<Vec<T>, Error> {
    match value.kind() {
        Kind::Vector | Kind::Seq | Kind::Set | Kind::Nil => {}
        _ => return Err(Error::expected(what, value)),
    }
    let mut items = Vec::new();
    // Items are borrowed only during the walk: a converted item that
    // borrows its value (a &str) must not outlive it, so items convert to
    // owned Rust values (T: 'a is tied to the collection, which holds them).
    value.each_item(|item| {
        let item: Value<'a> = unsafe { Value::from_raw(item.raw) };
        items.push(T::from_clorus(item)?);
        Ok(())
    })?;
    Ok(items)
}

impl<'a, T: FromClorus<'a>> FromClorus<'a> for Vec<T> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect(value, "a vector, list or set")
    }
}

impl<'a, T: FromClorus<'a> + Eq + Hash, S: BuildHasher + Default> FromClorus<'a> for HashSet<T, S> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect::<T>(value, "a set or collection").map(|items| items.into_iter().collect())
    }
}

impl<'a, T: FromClorus<'a> + Ord> FromClorus<'a> for BTreeSet<T> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect::<T>(value, "a set or collection").map(|items| items.into_iter().collect())
    }
}

fn entries<'a, K: FromClorus<'a>, V: FromClorus<'a>>(value: Value<'a>) -> Result<Vec<(K, V)>, Error> {
    let mut entries = Vec::new();
    value.each_entry(|key, val| {
        let (key, val): (Value<'a>, Value<'a>) = unsafe { (Value::from_raw(key.raw), Value::from_raw(val.raw)) };
        entries.push((K::from_clorus(key)?, V::from_clorus(val)?));
        Ok(())
    })?;
    Ok(entries)
}

impl<'a, K: FromClorus<'a> + Eq + Hash, V: FromClorus<'a>, S: BuildHasher + Default> FromClorus<'a> for HashMap<K, V, S> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        entries(value).map(|entries| entries.into_iter().collect())
    }
}

impl<'a, K: FromClorus<'a> + Ord, V: FromClorus<'a>> FromClorus<'a> for BTreeMap<K, V> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        entries(value).map(|entries| entries.into_iter().collect())
    }
}

fn values<T: IntoClorus>(items: impl IntoIterator<Item = T>) -> Result<Vec<Owned>, Error> {
    items.into_iter().map(IntoClorus::into_clorus).collect()
}

fn raws(items: Vec<Owned>) -> Vec<RawValue> {
    items.into_iter().map(Owned::into_raw).collect()
}

impl<T: IntoClorus> IntoClorus for Vec<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().vector)(items.as_ptr(), items.len()) })
    }
}

impl<T: IntoClorus + Clone> IntoClorus for &[T] {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.to_vec().into_clorus()
    }
}

impl<T: IntoClorus, const N: usize> IntoClorus for [T; N] {
    fn into_clorus(self) -> Result<Owned, Error> {
        Vec::from(self).into_clorus()
    }
}

impl<T: IntoClorus, S> IntoClorus for HashSet<T, S> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().set)(items.as_ptr(), items.len()) })
    }
}

impl<T: IntoClorus> IntoClorus for BTreeSet<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().set)(items.as_ptr(), items.len()) })
    }
}

fn map_of<K: IntoClorus, V: IntoClorus>(entries: impl IntoIterator<Item = (K, V)>) -> Result<Owned, Error> {
    let mut keys = Vec::new();
    let mut vals = Vec::new();
    for (key, val) in entries {
        keys.push(key.into_clorus()?);
        vals.push(val.into_clorus()?);
    }
    let (keys, vals) = (raws(keys), raws(vals));
    owned(unsafe { (api().map)(keys.as_ptr(), vals.as_ptr(), keys.len()) })
}

impl<K: IntoClorus, V: IntoClorus, S> IntoClorus for HashMap<K, V, S> {
    fn into_clorus(self) -> Result<Owned, Error> {
        map_of(self)
    }
}

impl<K: IntoClorus, V: IntoClorus> IntoClorus for BTreeMap<K, V> {
    fn into_clorus(self) -> Result<Owned, Error> {
        map_of(self)
    }
}

macro_rules! tuples {
    ($(($($name:ident $index:tt),+)),*) => {$(
        impl<$($name: IntoClorus),+> IntoClorus for ($($name,)+) {
            /// A tuple is a vector, as Clojure code writes a pair.
            fn into_clorus(self) -> Result<Owned, Error> {
                let items = raws(vec![$(self.$index.into_clorus()?),+]);
                owned(unsafe { (api().vector)(items.as_ptr(), items.len()) })
            }
        }
        impl<'a, $($name: FromClorus<'a>),+> FromClorus<'a> for ($($name,)+) {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                const LEN: usize = [$(stringify!($name)),+].len();
                if value.kind() != Kind::Vector && value.kind() != Kind::Seq {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                // Each item converted during the walk, which is as long as
                // the items of a seq made as it is walked live (as `collect`).
                let mut converted: ($(Option<$name>,)+) = ($(None::<$name>,)+);
                let mut count = 0usize;
                value.each_item(|item| {
                    let item: Value<'a> = unsafe { Value::from_raw(item.raw) };
                    match count {
                        $($index => converted.$index = Some($name::from_clorus(item)?),)+
                        _ => {}
                    }
                    count += 1;
                    Ok(())
                })?;
                if count != LEN {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                // As many items as the tuple has, each converted once.
                Ok(($(converted.$index.expect("each item is converted"),)+))
            }
        }
    )*};
}
tuples!((A 0), (A 0, B 1), (A 0, B 1, C 2), (A 0, B 1, C 2, D 3), (A 0, B 1, C 2, D 3, E 4), (A 0, B 1, C 2, D 3, E 4, F 5));

/// A Clorus value, passed to or returned from Rust as it is.
impl<'a> FromClorus<'a> for Owned {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        Ok(value.to_owned())
    }
}

impl IntoClorus for Owned {
    fn into_clorus(self) -> Result<Owned, Error> {
        Ok(self)
    }
}

// --- Handles -----------------------------------------------------------------

/// The key [`HandleClass::type_key`] holds for `T`.
pub fn type_key<T: ?Sized>() -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    erased_type_id::<T>().hash(&mut hasher);
    hasher.finish()
}

/// The `TypeId` of `T` with its lifetimes made `'static`: one for
/// `Context<'a, V>` and `Context<'static, V>`, so a value Rust lends with a
/// lifetime has the class its type has (as dtolnay's `typeid` finds it).
/// What a lifetime allows is kept apart by how such a value is reached: see
/// [`slot_of`].
fn erased_type_id<T: ?Sized>() -> TypeId {
    trait NonStaticAny {
        fn type_id(&self) -> TypeId
        where
            Self: 'static;
    }
    impl<T: ?Sized> NonStaticAny for PhantomData<T> {
        fn type_id(&self) -> TypeId
        where
            Self: 'static,
        {
            TypeId::of::<T>()
        }
    }
    let phantom = PhantomData::<T>;
    let erased: &dyn NonStaticAny = &phantom;
    // SAFETY: only the type's identity is read, never a value of it; types
    // differing in lifetimes alone are one type here, by intent.
    let erased: &(dyn NonStaticAny + 'static) = unsafe { std::mem::transmute(erased) };
    erased.type_id()
}

/// What a handle holds: a Rust value, and who has it borrowed. Borrows
/// follow Rust's rules, checked as the value is used: any number of `&`,
/// or one `&mut`. A borrow another thread holds is waited for; one this
/// thread holds that conflicts is an error (Rust would not compile it), so
/// a call passing one handle as both `&mut` and `&` never deadlocks.
///
/// A value whose type is not `Send` stays on the thread that made it: used
/// from another, it is an `:illegal-state` error; dropped from another, it
/// is leaked, as dropping it there would be unsound.
pub struct Slot<T> {
    borrows: Mutex<Borrows>,
    released: Condvar,
    /// The thread a value that is not `Send` stays on.
    owner: Option<ThreadId>,
    /// Whether threads may hold `&` borrows at once (the type is `Sync`).
    sync: bool,
    /// None once a method taking `self` has taken it, and for a loan.
    value: UnsafeCell<Option<T>>,
    /// What a lent handle points at, borrowed from a call (see `Lease`).
    loan: Option<Loan<T>>,
}

/// A value a call lends Clorus code (`&mut Window`): reached through the
/// pointer while the call runs, dead once it returns.
struct Loan<T> {
    value: *mut T,
    mutable: bool,
    live: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

thread_local! {
    /// The loans of each call into Clorus running on this thread, innermost
    /// last (see `Lease`).
    static LEASES: std::cell::RefCell<Vec<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The span of a call into Clorus (a closure's, a reify's method's) in
/// which the references Rust passed it are lent: the handles made of them
/// die when it ends, however it ends, so Clorus code cannot use one after
/// the Rust value it points at is gone. A reference converted outside any
/// lease (an async callback's, whose function runs later) is dead at once.
pub struct Lease(());

impl Lease {
    pub fn open() -> Lease {
        LEASES.with(|leases| leases.borrow_mut().push(Vec::new()));
        Lease(())
    }

    /// Whether a loan made now lives, registered to end with the lease.
    fn register() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        LEASES.with(|leases| match leases.borrow_mut().last_mut() {
            Some(loans) => {
                let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                loans.push(live.clone());
                live
            }
            None => std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let loans = LEASES.with(|leases| leases.borrow_mut().pop()).unwrap_or_default();
        for live in loans {
            live.store(false, Ordering::Release);
        }
    }
}

#[derive(Default)]
struct Borrows {
    /// One entry per `&` borrow, by the thread holding it.
    shared: Vec<ThreadId>,
    exclusive: Option<ThreadId>,
}

// SAFETY: the value is reached only through `read` and `write`, which give
// a thread `&T` only when `T` is `Sync` or no other thread has it borrowed,
// and `&mut T` only to one thread at a time; a value that is not `Send` is
// reached only from its owner thread.
unsafe impl<T> Send for Slot<T> {}
unsafe impl<T> Sync for Slot<T> {}

impl<T> Slot<T> {
    /// A value any thread may use.
    pub fn shared(value: T, sync: bool) -> Self
    where
        T: Send,
    {
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner: None, sync, value: UnsafeCell::new(Some(value)), loan: None }
    }

    /// A value that stays on this thread.
    pub fn bound(value: T) -> Self {
        let owner = Some(std::thread::current().id());
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner, sync: false, value: UnsafeCell::new(Some(value)), loan: None }
    }

    /// A value lent by the call running on this thread, mutably or not:
    /// it stays on this thread, and lives as long as the call's lease.
    pub fn lent(value: *mut T, mutable: bool) -> Self {
        let owner = Some(std::thread::current().id());
        let loan = Some(Loan { value, mutable, live: Lease::register() });
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner, sync: false, value: UnsafeCell::new(None), loan }
    }

    /// Why its value cannot be reached, if it cannot: taken, or a loan
    /// whose call has returned.
    fn unavailable(&self) -> Option<Error> {
        match &self.loan {
            Some(loan) if !loan.live.load(Ordering::Acquire) => Some(Error::new(
                ErrorKind::IllegalState,
                format!(
                    "the {} was lent to Clorus code by a call that has returned, so it is gone",
                    std::any::type_name::<T>()
                ),
            )),
            Some(_) => None,
            None => self.is_taken().then(|| self.taken()),
        }
    }

    /// Its value, borrowed or lent.
    ///
    /// # Safety
    /// A borrow is registered (see `read` and `write`).
    unsafe fn get(&self) -> *mut T {
        match &self.loan {
            Some(loan) => loan.value,
            None => (*self.value.get()).as_mut().expect("a borrow is only of a value there"),
        }
    }

    fn on_its_thread(&self) -> Result<ThreadId, Error> {
        let me = std::thread::current().id();
        match self.owner {
            Some(owner) if owner != me => Err(Error::new(
                ErrorKind::IllegalState,
                format!("a {} stays on the thread that made it, as it is not Send", std::any::type_name::<T>()),
            )),
            _ => Ok(me),
        }
    }

    fn taken(&self) -> Error {
        Error::new(
            ErrorKind::IllegalState,
            format!("the {} was taken by a call that takes it by value", std::any::type_name::<T>()),
        )
    }

    fn is_taken(&self) -> bool {
        // SAFETY: read with `borrows` locked, which `take` holds to change it.
        unsafe { (*self.value.get()).is_none() }
    }

    fn already_borrowed(&self, how: &str) -> Error {
        Error::new(ErrorKind::IllegalState, format!("the {} is already borrowed{how}", std::any::type_name::<T>()))
    }

    fn borrows(&self) -> MutexGuard<'_, Borrows> {
        self.borrows.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The value, borrowed `&`.
    pub fn read(&self) -> Result<SlotRef<'_, T>, Error> {
        let me = self.on_its_thread()?;
        let mut borrows = self.borrows();
        loop {
            if borrows.exclusive == Some(me) {
                return Err(self.already_borrowed(" mutably"));
            }
            let alongside = self.sync || borrows.shared.iter().all(|t| *t == me);
            if borrows.exclusive.is_none() && alongside {
                if let Some(error) = self.unavailable() {
                    return Err(error);
                }
                borrows.shared.push(me);
                return Ok(SlotRef { slot: self });
            }
            borrows = self.released.wait(borrows).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The value, borrowed `&mut`.
    pub fn write(&self) -> Result<SlotMut<'_, T>, Error> {
        let me = self.on_its_thread()?;
        let mut borrows = self.borrows();
        loop {
            if borrows.exclusive == Some(me) || borrows.shared.contains(&me) {
                return Err(self.already_borrowed(""));
            }
            if borrows.exclusive.is_none() && borrows.shared.is_empty() {
                if let Some(error) = self.unavailable() {
                    return Err(error);
                }
                if self.loan.as_ref().is_some_and(|loan| !loan.mutable) {
                    return Err(Error::new(
                        ErrorKind::IllegalState,
                        format!("the {} is lent as & by the call, so it cannot be changed", std::any::type_name::<T>()),
                    ));
                }
                borrows.exclusive = Some(me);
                return Ok(SlotMut { slot: self });
            }
            borrows = self.released.wait(borrows).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The value itself, for a method taking `self`: the handle holds
    /// nothing after.
    pub fn take(&self) -> Result<T, Error> {
        if self.loan.is_some() {
            return Err(Error::new(
                ErrorKind::IllegalState,
                format!("the {} is lent by a call, so a method cannot take it by value", std::any::type_name::<T>()),
            ));
        }
        let borrowed = self.write()?;
        // SAFETY: the one borrow there is, which `borrowed` holds.
        let value = unsafe { (*self.value.get()).take() };
        drop(borrowed);
        Ok(value.expect("write checked it is there"))
    }
}

/// A `&` borrow of a handle's value.
pub struct SlotRef<'a, T> {
    slot: &'a Slot<T>,
}

impl<T> std::ops::Deref for SlotRef<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: a `&` borrow is registered (see `Slot`).
        unsafe { &*self.slot.get() }
    }
}

impl<T> Drop for SlotRef<'_, T> {
    fn drop(&mut self) {
        let me = std::thread::current().id();
        let mut borrows = self.slot.borrows();
        if let Some(at) = borrows.shared.iter().position(|t| *t == me) {
            borrows.shared.swap_remove(at);
        }
        drop(borrows);
        self.slot.released.notify_all();
    }
}

/// A `&mut` borrow of a handle's value.
pub struct SlotMut<'a, T> {
    slot: &'a Slot<T>,
}

impl<T> std::ops::Deref for SlotMut<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the one borrow there is (see `Slot`).
        unsafe { &*self.slot.get() }
    }
}

impl<T> std::ops::DerefMut for SlotMut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the one borrow there is (see `Slot`); a loan's is `&mut`
        // (`write` refuses one lent as `&`).
        unsafe { &mut *self.slot.get() }
    }
}

impl<T> Drop for SlotMut<'_, T> {
    fn drop(&mut self) {
        self.slot.borrows().exclusive = None;
        self.slot.released.notify_all();
    }
}

/// A Clorus value holding `slot`, of `class` (`class` describes `T`).
///
/// # Safety
/// `class` describes `T`: its `drop` is [`drop_slot::<T>`].
pub unsafe fn handle<T>(slot: Slot<T>, class: &'static HandleClass) -> Owned {
    let object = Box::into_raw(Box::new(slot)) as *mut c_void;
    Owned::from_raw((api().handle)(object, class))
}

/// The slot of a `T` a handle holds, when it holds one: never one Rust
/// lends Clorus code for a call (see [`Slot::lent`]). Its type's key is the
/// same whatever its lifetimes, so a `T` found by type here, where `T` may
/// be chosen `'static`, could be one that borrows for less: what such a
/// value is reached by is [`lent_receiver`].
pub fn slot_of<'a, T: 'static>(value: Value<'a>) -> Option<&'a Slot<T>> {
    any_slot_of::<T>(value).filter(|slot| slot.loan.is_none())
}

fn any_slot_of<'a, T>(value: Value<'a>) -> Option<&'a Slot<T>> {
    let object = unsafe { (api().handle_of)(value.raw, type_key::<T>()) };
    // SAFETY: a handle of `T`'s type key holds a `Slot<T>` (see `handle`).
    (!object.is_null()).then(|| unsafe { &*(object as *const Slot<T>) })
}

/// Why `value` cannot be passed where Rust takes a `T` (or a reference to
/// one): it is a `T` Rust lent Clorus code for a call, which is reached as
/// the receiver of its methods only.
fn lent_refused<T>(value: Value<'_>) -> Option<Error> {
    any_slot_of::<T>(value).filter(|slot| slot.loan.is_some()).map(|_| {
        Error::new(
            ErrorKind::IllegalState,
            format!(
                "the {} is lent to Clorus code by the call running, so only its methods can be called on it, not passed to Rust",
                std::any::type_name::<T>()
            ),
        )
    })
}

/// The `drop` of a [`HandleClass`] for `T`.
///
/// # Safety
/// `object` is a `Box<Slot<T>>` made by [`handle`].
pub unsafe extern "C" fn drop_slot<T>(object: *mut c_void) {
    let slot = Box::from_raw(object as *mut Slot<T>);
    if slot.owner.is_some_and(|owner| owner != std::thread::current().id()) {
        // Not Send: dropping it here would be unsound.
        std::mem::forget(slot);
    }
}

/// Make `(.name handle args…)` on a handle of `T` call `f`, `T` being the
/// type `ty` returns (`ty` is never called: it names the type).
///
/// # Safety
/// `f` treats its receiver as a handle of `T`.
pub unsafe fn add_method<T: 'static>(_ty: impl FnOnce() -> T, name: &'static str, arity: usize, f: MethodFn) {
    (api().add_method)(type_key::<T>(), name.as_ptr(), name.len(), arity, f)
}

/// The slot of the handle a method is called on, `T` being the type `ty`
/// returns (`ty` is never called: it names the type).
///
/// # Safety
/// `receiver` is live for the call.
pub unsafe fn receiver<'a, T: 'static>(receiver: RawValue, _ty: impl FnOnce() -> T) -> Result<&'a Slot<T>, Error> {
    let value = Value::from_raw(receiver);
    slot_of::<T>(value).ok_or_else(|| lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value)))
}

/// The receiver of a method of a type with no lifetimes (`rustc` names it
/// with none: the bridge calls this only then), whether a handle of it or
/// one Rust lent Clorus code: a `T` that is `'static` borrows nothing a
/// call's end frees.
///
/// # Safety
/// `receiver` is a live value for the call; `T` has no lifetimes.
pub unsafe fn lent_receiver<'a, T: 'static>(receiver: RawValue, _ty: impl FnOnce() -> T) -> Result<&'a Slot<T>, Error> {
    let value = Value::from_raw(receiver);
    any_slot_of::<T>(value).ok_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))
}

/// A value of any type, for code that is type-checked and never run: it
/// names what a call returns without making the call.
/// What a step of an iterator returns at its end (see [`clojure::Step`]).
pub fn end() -> Owned {
    unsafe { Owned::from_raw((api().end)()) }
}

/// Clojure's functions on Rust values, as methods of every type that has
/// what each needs: the bridge settles them on each type the program's
/// values can have, as it settles the methods the program calls, so `(+ a
/// b)` on two `Vec3`s calls `Vec3`'s `Add` and returns what it returns.
/// (`count` and `get` are the types' own `len` and `get`.)
pub mod clojure {
    /// Each of Clojure's functions on Rust values: the name the runtime
    /// looks it up by (no Rust method can be called by it), how many
    /// arguments it takes beside the value, and the Rust method it calls.
    pub const FUNCTIONS: &[(&str, usize, &str)] = &[
        (ADD, 1, "clorus_add"),
        (SUB, 1, "clorus_sub"),
        (MUL, 1, "clorus_mul"),
        (DIV, 1, "clorus_div"),
        (NEGATE, 0, "clorus_neg"),
        (NEXT, 0, "clorus_next"),
        (ITEMS, 0, "clorus_iter"),
        (MOVE_ITEMS, 0, "clorus_iter"),
        (COUNT, 0, "len"),
        (GET, 1, "get"),
        (DATAFY, 0, "clorus_datafy"),
    ];

    /// The functions whose results are always Clorus data (an integer, a
    /// map), never a Rust value a method could be called on.
    pub const GIVING_DATA: &[&str] = &[COUNT, DATAFY];

    pub const ADD: &str = "clojure.core/+";
    pub const SUB: &str = "clojure.core/-";
    pub const MUL: &str = "clojure.core/*";
    pub const DIV: &str = "clojure.core//";
    /// `(- x)`.
    pub const NEGATE: &str = "clojure.core/negate";
    /// One step of `seq` over an iterator.
    pub const NEXT: &str = "clojure.core/next-item";
    /// The iterator `seq` walks over a collection: of a copy of it.
    pub const ITEMS: &str = "clojure.core/items";
    /// An iterator that cannot be copied, moved into the seq that walks it
    /// (the first time `seq` is called on it; the value keeps that seq).
    pub const MOVE_ITEMS: &str = "clojure.core/move-items";
    pub const COUNT: &str = "clojure.core/count";
    pub const GET: &str = "clojure.core/get";
    /// A value as Clorus data, for a type that is `Serialize` (see
    /// [`crate::data`]).
    pub const DATAFY: &str = "clojure.datafy/datafy";

    /// One step of an iterator: an item, or the end.
    pub enum Step<T> {
        Item(T),
        End,
    }

    macro_rules! operator {
        ($trait_:ident, $method:ident, $std:ident, $op:ident) => {
            /// The operator, as Clojure's function of the same name calls it.
            pub trait $trait_<R> {
                type Output;
                fn $method(self, r: R) -> Self::Output;
            }
            impl<T: std::ops::$std<R>, R> $trait_<R> for T {
                type Output = <T as std::ops::$std<R>>::Output;
                fn $method(self, r: R) -> Self::Output {
                    std::ops::$std::$op(self, r)
                }
            }
        };
    }

    operator!(ClorusAdd, clorus_add, Add, add);
    operator!(ClorusSub, clorus_sub, Sub, sub);
    operator!(ClorusMul, clorus_mul, Mul, mul);
    operator!(ClorusDiv, clorus_div, Div, div);

    /// `(- x)`: `Neg`.
    pub trait ClorusNeg {
        type Output;
        fn clorus_neg(self) -> Self::Output;
    }
    impl<T: std::ops::Neg> ClorusNeg for T {
        type Output = T::Output;
        fn clorus_neg(self) -> T::Output {
            -self
        }
    }

    /// The next item of an iterator, as `seq` walks one.
    pub trait ClorusNext {
        type Item;
        fn clorus_next(&mut self) -> Step<Self::Item>;
    }
    impl<T: Iterator> ClorusNext for T {
        type Item = T::Item;
        fn clorus_next(&mut self) -> Step<T::Item> {
            match self.next() {
                Some(item) => Step::Item(item),
                None => Step::End,
            }
        }
    }

    /// A value as Clorus data, as `clojure.datafy/datafy` gives it: for a
    /// type that is `Serialize`, when the bridge's crates use serde.
    #[cfg(feature = "serde")]
    pub trait ClorusDatafy {
        fn clorus_datafy(&self) -> Result<crate::data::Data, crate::data::Unmade>;
    }
    #[cfg(feature = "serde")]
    impl<T: serde::Serialize + ?Sized> ClorusDatafy for T {
        fn clorus_datafy(&self) -> Result<crate::data::Data, crate::data::Unmade> {
            crate::data::datafy(self)
        }
    }

    /// An iterator over a collection's items, as `seq` walks one: of a copy
    /// of it, as Clojure's `seq` leaves its collection as it was.
    pub trait ClorusIter {
        type IntoIter;
        fn clorus_iter(self) -> Self::IntoIter;
    }
    impl<T: IntoIterator> ClorusIter for T {
        type IntoIter = T::IntoIter;
        fn clorus_iter(self) -> T::IntoIter {
            self.into_iter()
        }
    }
}

pub fn never<T>() -> T {
    unreachable!("names a type; never called")
}

/// A reference a closure is passed: a `&T` or `&mut T`, lent to Clorus
/// code as a handle of `T` (see [`Lease`]).
pub trait LentArg {
    type Of;
}

impl<T> LentArg for &T {
    type Of = T;
}

impl<T> LentArg for &mut T {
    type Of = T;
}

/// Where code that is type-checked and never run records the type of a
/// reference a closure is passed (see [`lend_type`]). It holds nothing and
/// is `Copy`, `Send` and `Sync`, so the closure that records the type is
/// moved it and keeps any bound its callee sets (`'static`, `Send`).
pub struct LentSlot<T>(PhantomData<fn() -> T>);

impl<T> Clone for LentSlot<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for LentSlot<T> {}

/// A slot for [`lend_type`] to record a type in.
pub fn lent_slot<T>() -> LentSlot<T> {
    LentSlot(PhantomData)
}

/// Record in `slot` the type `arg` refers to: inside a closure passed to a
/// Rust function, never run, so [`lent_type`] names it.
pub fn lend_type<A: LentArg>(_slot: LentSlot<A::Of>, _arg: A) {}

/// Make `a` and `b` of one type, for code that is type-checked and never
/// run.
pub fn same_type<T>(_a: &T, _b: &T) {}

/// The type a closure's reference argument refers to, as [`lend_type`]
/// recorded it: for code that is type-checked and never run.
pub fn lent_type<T>(_slot: LentSlot<T>) -> T {
    unreachable!("names a type; never called")
}

/// The value `f` returns, for code that is type-checked and never run.
pub fn type_of<T>(_f: impl FnOnce() -> T) -> T {
    unreachable!("names a type; never called")
}

/// The full name of the type of the value `f` returns (`counters::Counter`),
/// for code that is never run: what a project's contracts are checked
/// against (see the bridge's `clorus_contract_refuses`).
pub fn type_name_of<T>(_f: impl FnOnce() -> T) -> &'static str {
    std::any::type_name::<T>()
}

/// Write `text` to `write`: what a class's `display` and `debug` do.
///
/// # Safety
/// `write` and `context` are the runtime's.
pub unsafe fn write_text(context: *mut c_void, write: WriteFn, text: &str) {
    write(context, text.as_ptr(), text.len());
}

/// The value a class function is given, borrowed `&`, or why it cannot be.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
unsafe fn read_object<'a, T>(object: *mut c_void) -> Result<SlotRef<'a, T>, Error> {
    (*(object as *const Slot<T>)).read()
}

fn unreadable(error: Error) -> String {
    match error {
        Error::New { message, .. } | Error::Returned { message, .. } => format!("<{message}>"),
        Error::Raised(_) => "<unreadable>".to_string(),
    }
}

/// The `display` of a [`HandleClass`] for a `T: Display`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn display_of<T: std::fmt::Display>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    let text = read_object::<T>(object).map(|v| v.to_string()).unwrap_or_else(unreadable);
    write_text(context, write, &text);
}

/// The `debug` of a [`HandleClass`] for a `T: Debug`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn debug_of<T: std::fmt::Debug>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    let text = read_object::<T>(object).map(|v| format!("{:?}", &*v)).unwrap_or_else(unreadable);
    write_text(context, write, &text);
}

/// The `eq` of a [`HandleClass`] for a `T: PartialEq`: false when either
/// cannot be read now.
///
/// # Safety
/// Both are `Slot<T>`s held by handles.
pub unsafe extern "C" fn eq_of<T: PartialEq>(a: *mut c_void, b: *mut c_void) -> bool {
    match (read_object::<T>(a), read_object::<T>(b)) {
        (Ok(a), Ok(b)) => *a == *b,
        _ => false,
    }
}

/// The `hash` of a [`HandleClass`] for a `T: Hash`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn hash_of<T: Hash>(object: *mut c_void) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Ok(value) = read_object::<T>(object) {
        value.hash(&mut hasher);
    }
    hasher.finish()
}

/// The `compare` of a [`HandleClass`] for a `T: PartialOrd`.
///
/// # Safety
/// Both are `Slot<T>`s held by handles.
pub unsafe extern "C" fn compare_of<T: PartialOrd>(a: *mut c_void, b: *mut c_void) -> i32 {
    let (Ok(a), Ok(b)) = (read_object::<T>(a), read_object::<T>(b)) else { return 2 };
    match (*a).partial_cmp(&*b) {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Equal) => 0,
        Some(std::cmp::Ordering::Greater) => 1,
        None => 2,
    }
}

// --- Calls -------------------------------------------------------------------

thread_local! {
    static PANIC_MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// How many [`call`]s, callbacks and futures this thread is running
    /// with panics caught: where a panic's message is kept for Clorus,
    /// not printed.
    static CATCHING: Cell<usize> = const { Cell::new(0) };
    /// What was last set unwinding through Rust on this thread toward a
    /// [`call`], and whether it still is: its payload holds the `Arc`, so
    /// once any code catches it and drops it, it is no longer unwinding.
    static UNWINDING: RefCell<Option<(Unwinding, std::sync::Weak<()>)>> = const { RefCell::new(None) };
}

/// A Clorus exception, or a Rust panic's message, unwinding through Rust.
enum Unwinding {
    Exception(Owned),
    Panic(String),
}

impl Unwinding {
    fn text(self) -> String {
        match self {
            Unwinding::Exception(exception) => {
                let report = unsafe { Owned::from_raw((api().report)(exception.borrow().raw())) };
                report.borrow().as_str().unwrap_or("an exception").to_string()
            }
            Unwinding::Panic(message) => message,
        }
    }
}

/// `body`, run with panics caught: one that panics keeps its message for
/// Clorus to raise, and nothing it was unwinding is left in flight.
fn catching<T>(body: impl FnOnce() -> T) -> std::thread::Result<T> {
    quiet_panics();
    struct Depth;
    impl Drop for Depth {
        fn drop(&mut self) {
            CATCHING.with(|c| c.set(c.get() - 1));
        }
    }
    // Nothing of a call unwinds as another starts: what is left was caught
    // by Rust code (a task runtime catching its tasks' panics).
    UNWINDING.with(|u| u.borrow_mut().take());
    CATCHING.with(|c| c.set(c.get() + 1));
    let depth = Depth;
    let outcome = catch_unwind(AssertUnwindSafe(body));
    drop(depth);
    UNWINDING.with(|u| u.borrow_mut().take());
    outcome
}

/// Mark `unwinding` as unwinding on this thread, for as long as the `Arc`
/// returned, which its payload holds, is alive.
fn unwinding(unwinding: Unwinding) -> std::sync::Arc<()> {
    let alive = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&alive);
    UNWINDING.with(|u| *u.borrow_mut() = Some((unwinding, weak)));
    alive
}

/// Unwind with `payload` again, a callback's exception or a panic, to the
/// [`call`] below.
fn rethrow(payload: Box<dyn std::any::Any + Send>) -> ! {
    let payload = match payload.downcast::<Thrown>() {
        Ok(thrown) => {
            let weak = std::sync::Arc::downgrade(&thrown.1);
            UNWINDING.with(|u| *u.borrow_mut() = Some((Unwinding::Exception(thrown.0.clone()), weak)));
            std::panic::resume_unwind(thrown)
        }
        Err(payload) => payload,
    };
    let message = match payload.downcast_ref::<Panicked>() {
        Some(panicked) => panicked.message.clone(),
        None => PANIC_MESSAGE
            .with(|m| m.borrow().clone())
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a Rust panic".to_string()),
    };
    let alive = unwinding(Unwinding::Panic(message.clone()));
    std::panic::resume_unwind(Box::new(Panicked { message, _alive: alive }))
}

/// A Rust panic carried through a callback to the [`call`] below, which
/// raises its message.
struct Panicked {
    message: String,
    /// Held while it unwinds (see `UNWINDING`).
    _alive: std::sync::Arc<()>,
}

/// Run an adapter's body: its result, owned, or the exception for Clorus
/// to throw: the `Error` it returned, or a panic's message. A panic never
/// unwinds into Clorus.
pub fn call(body: impl FnOnce() -> Result<Owned, Error>) -> RawValue {
    // In the executor's context, as Rust code under its runtime is.
    let mut body = Some(body);
    let mut outcome = None;
    (executor().enter)(&mut || outcome = Some(catching(body.take().expect("called once"))));
    match outcome.expect("enter runs its function") {
        Ok(Ok(value)) => value.into_raw(),
        Ok(Err(error)) => error.into_exception(),
        Err(payload) => {
            let payload = match payload.downcast::<Thrown>() {
                Ok(thrown) => return thrown.0.into_raw(),
                Err(payload) => payload,
            };
            if let Some(panicked) = payload.downcast_ref::<Panicked>() {
                PANIC_MESSAGE.with(|m| m.borrow_mut().take());
                return Error::new(ErrorKind::Runtime, panicked.message.clone()).into_exception();
            }
            let message = PANIC_MESSAGE
                .with(|m| m.borrow_mut().take())
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a Rust panic".to_string());
            Error::new(ErrorKind::Runtime, message).into_exception()
        }
    }
}

/// A Clorus exception unwinding through Rust: what a [`Function`] raised,
/// carried to the [`call`] that called the Rust code calling it, which
/// raises it again, unchanged.
struct Thrown(Owned, std::sync::Arc<()>);

// SAFETY: a Clorus value may be used from any thread.
unsafe impl Send for Thrown {}

/// Unwind with `exception`, to the [`call`] below.
fn throw(exception: Owned) -> ! {
    let alive = unwinding(Unwinding::Exception(exception.clone()));
    // `resume_unwind`, not `panic!`: no panic hook runs, nothing is printed.
    std::panic::resume_unwind(Box::new(Thrown(exception, alive)))
}

/// A Clorus function passed to Rust: what a closure calls. Clojure's
/// functions, and what it calls as one (a keyword, a map...).
#[derive(Clone)]
pub struct Function {
    value: Owned,
    /// The call it was passed to, and as which argument: what its errors
    /// name.
    callee: &'static str,
    position: usize,
}

// SAFETY: a Clorus function may be called from any thread, as a future's is.
unsafe impl Send for Function {}
unsafe impl Sync for Function {}

impl Function {
    /// Call it with `args`, as a closure does: its value as `R`. What it
    /// raises, or a value that is not an `R`, unwinds to the Clorus code
    /// that called into Rust, which gets the exception.
    pub fn call_back<R: FromCallback>(&self, args: &[Owned]) -> R {
        self.converted(self.value_of(args))
    }

    /// Its value called with `args`; what it raises unwinds.
    pub fn value_of(&self, args: &[Owned]) -> Owned {
        let raw: Vec<RawValue> = args.iter().map(|a| a.borrow().raw()).collect();
        let result = unsafe { Owned::from_raw((api().call)(self.value.borrow().raw(), raw.as_ptr(), raw.len())) };
        if result.borrow().kind() == Kind::Exception {
            throw(result);
        }
        result
    }

    /// A value it returned, as `R`; one that is not an `R` unwinds.
    fn converted<R: FromCallback>(&self, result: Owned) -> R {
        self.taken(R::from_callback(result))
    }

    /// A value it returned as Rust takes it, or the error making it one
    /// raised, as a function's value Rust cannot take is.
    pub fn taken<R>(&self, value: Result<R, Error>) -> R {
        match value {
            Ok(value) => value,
            Err(Error::New { kind, message }) => {
                let message = format!("{}: argument {}, a function, returned a value Rust cannot take: {message}", self.callee, self.position);
                throw(unsafe { Owned::from_raw(Error::new(kind, message).into_exception()) })
            }
            Err(error) => throw(unsafe { Owned::from_raw(error.into_exception()) }),
        }
    }
}

/// What a closure returns for a Rust function taking one that returns a
/// future (`F: Fn(T) -> Fut, Fut: Future<Output = U>`, or `AsyncFn(T) -> U`):
/// a future whose first poll runs the Clorus function on a thread of its
/// own, never the executor's, so a slow function, or one waiting on other
/// async calls, does not hold up the executor's threads. A Clorus future
/// the function returns is waited for there too: Rust gets its value.
/// What the function throws comes out of the future, unwinding to the
/// Clorus code that called into Rust. Dropped before it is done, the
/// future leaves the function to run to its end, as Clojure's future does.
pub struct CallbackFuture<R> {
    call: Option<(Function, Vec<Owned>)>,
    state: std::sync::Arc<CallbackState<R>>,
}

struct CallbackState<R> {
    outcome: std::sync::Mutex<Option<std::thread::Result<R>>>,
    waker: std::sync::Mutex<Option<std::task::Waker>>,
}

/// The future a closure returns calling `function` with `args`.
pub fn callback_future<R: FromCallback + Send + 'static>(function: Function, args: Vec<Owned>) -> CallbackFuture<R> {
    let state = std::sync::Arc::new(CallbackState { outcome: std::sync::Mutex::new(None), waker: std::sync::Mutex::new(None) });
    CallbackFuture { call: Some((function, args)), state }
}

// SAFETY: the arguments are Clorus values, which may move to any thread.
unsafe impl<R: Send> Send for CallbackFuture<R> {}

impl<R> Unpin for CallbackFuture<R> {}

impl<R: FromCallback + Send + 'static> std::future::Future for CallbackFuture<R> {
    type Output = R;
    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<R> {
        *self.state.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        if let Some((function, args)) = self.call.take() {
            struct Call(Function, Vec<Owned>);
            // SAFETY: as for the future.
            unsafe impl Send for Call {}
            let call = Call(function, args);
            let state = self.state.clone();
            std::thread::Builder::new()
                .name("clorus-callback".to_string())
                .spawn(move || {
                    // The whole wrapper, not its fields, moves here.
                    let call = call;
                    let Call(function, args) = call;
                    let outcome = catching(|| {
                        let value = function.value_of(&args);
                        let ready = unsafe { Owned::from_raw((api().ready)(value.borrow().raw())) };
                        if ready.borrow().kind() == Kind::Exception {
                            throw(ready);
                        }
                        function.converted::<R>(ready)
                    });
                    *state.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
                    if let Some(waker) = state.waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        waker.wake();
                    }
                })
                .expect("could not start a thread for a callback");
        }
        match self.state.outcome.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(Ok(value)) => std::task::Poll::Ready(value),
            // Unwind in the task, as a callback's exception does.
            Some(Err(payload)) => rethrow(payload),
            None => std::task::Poll::Pending,
        }
    }
}

impl<'b> FromArg<'b> for Function {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let value = arg.value();
        if unsafe { (api().callable)(value.raw()) } {
            Ok(Function { value: value.to_owned(), callee: arg.callee, position: arg.position })
        } else {
            Err(Error::expected("a function", value))
        }
    }
}

/// A Clorus value implementing a Rust trait: a `reify` of the trait, which
/// the bridge's struct for that `reify` holds and calls back, method by
/// method, as a closure calls its function (see docs/RUST_INTEROP.md).
#[derive(Clone)]
pub struct Reified {
    value: Owned,
    /// The trait, as the program's protocol names it (`geo::Shape`).
    protocol: &'static str,
}

// SAFETY: a Clorus value may be used from any thread.
unsafe impl Send for Reified {}
unsafe impl Sync for Reified {}

impl std::fmt::Debug for Reified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.value.borrow().describe())
    }
}

/// Whether `value` is a reify of `protocol` defining exactly `methods`:
/// the `reify` a bridge struct was generated for. (Another of the same
/// trait defining other methods has its own struct: the trait's default
/// methods are those it leaves out.)
pub fn reifies(value: Value<'_>, protocol: &str, methods: &[&str]) -> bool {
    let names = unsafe { Owned::from_raw((api().own_methods)(value.raw(), protocol.as_ptr(), protocol.len())) };
    if names.borrow().is_nil() {
        return false;
    }
    let mut defined: Vec<String> = Vec::new();
    let read = names.borrow().each_item(|name| {
        defined.push(name.as_str().unwrap_or_default().to_string());
        Ok(())
    });
    defined.sort();
    let mut wanted: Vec<&str> = methods.to_vec();
    wanted.sort();
    read.is_ok() && defined.iter().map(String::as_str).eq(wanted)
}

/// Each item of a seqable argument as `each` makes it: an error naming the
/// first item it makes nothing of, as `what` describes what it takes.
pub fn items_as<T>(arg: &Arg, what: &str, mut each: impl FnMut(Value<'_>) -> Option<T>) -> Result<Vec<T>, Error> {
    let value = arg.value();
    if !seqable(value) {
        return Err(arg.named(Error::expected(&format!("a collection of {what}"), value)));
    }
    let mut items = Vec::new();
    let mut failed = None;
    let read = value.each_item(|item| {
        match each(item) {
            Some(made) => items.push(made),
            None if failed.is_none() => failed = Some((items.len(), item.describe())),
            None => {}
        }
        Ok(())
    });
    read.map_err(|error| arg.named(error))?;
    match failed {
        Some((at, described)) => Err(arg.named(Error::new(
            ErrorKind::Cast,
            format!("item {at} must be {what}, not {described}"),
        ))),
        None => Ok(items),
    }
}

/// Whether every item of a seqable `value` is one `each` accepts: false for
/// a value that is no collection.
pub fn all_items(value: Value<'_>, mut each: impl FnMut(Value<'_>) -> bool) -> bool {
    if !seqable(value) {
        return false;
    }
    let mut all = true;
    let read = value.each_item(|item| {
        all = all && each(item);
        Ok(())
    });
    read.is_ok() && all
}

/// Whether a value is a collection whose items a parameter taking many
/// values reads: a vector, set, list or other seq; not a string or map.
fn seqable(value: Value<'_>) -> bool {
    matches!(value.kind(), Kind::Vector | Kind::Set | Kind::Seq)
}

impl Reified {
    /// A reify of `protocol`, which the caller has checked it is (see
    /// [`reifies`]).
    pub fn new(value: Value<'_>, protocol: &'static str) -> Reified {
        Reified { value: value.to_owned(), protocol }
    }

    /// Call its method `name`, as the trait's method does: with the value
    /// itself first, then `args`. What the method raises, or a value that is
    /// not an `R`, unwinds to the Clorus code that called into Rust.
    pub fn invoke<R: FromCallback>(&self, name: &str, args: &[Owned]) -> R {
        self.taken(name, R::from_callback(self.invoke_value(name, args)))
    }

    /// The value its method `name` returns called with `args`, as Clorus
    /// made it; what the method raises unwinds.
    pub fn invoke_value(&self, name: &str, args: &[Owned]) -> Owned {
        let key = format!("{}/{name}", self.protocol);
        let mut raw: Vec<RawValue> = vec![self.value.borrow().raw()];
        raw.extend(args.iter().map(|a| a.borrow().raw()));
        let result = unsafe { Owned::from_raw((api().invoke)(key.as_ptr(), key.len(), raw.as_ptr(), raw.len())) };
        if result.borrow().kind() == Kind::Exception {
            throw(result);
        }
        result
    }

    /// The value of its method `name` as Rust takes it; one Rust cannot
    /// take unwinds, saying so.
    pub fn taken<R>(&self, name: &str, value: Result<R, Error>) -> R {
        match value {
            Ok(value) => value,
            Err(Error::New { kind, message }) => {
                let message = format!("{}::{name}: the reify's method returned a value Rust cannot take: {message}", self.protocol);
                throw(unsafe { Owned::from_raw(Error::new(kind, message).into_exception()) })
            }
            Err(error) => throw(unsafe { Owned::from_raw(error.into_exception()) }),
        }
    }
}

/// A value Clorus code returned, wanted as a `T` Rust names: a reify's
/// method's under a hint (where the trait's method returns `impl Trait`),
/// or a closure's whose type a generic call takes from it (see
/// [`called_like!`]). A type with a Clojure meaning is converted; else a
/// handle of a `T` gives its value, copied when it can be, taken when it
/// cannot (a UI toolkit's view). Which, the type settles where `T` is known
/// (see [`invoked_as!`]).
pub struct Want<T>(std::cell::Cell<Option<Owned>>, std::marker::PhantomData<T>);

impl<T> Want<T> {
    pub fn new(value: Owned) -> Self {
        Want(std::cell::Cell::new(Some(value)), std::marker::PhantomData)
    }

    /// A want of the type `ty` returns (never run): for a closure whose
    /// value is of a type the bridge names by an expression of it.
    pub fn like(value: Owned, _ty: impl FnOnce() -> T) -> Self {
        Self::new(value)
    }

    fn value(&self) -> Owned {
        self.0.take().expect("a wanted value is taken once")
    }
}

/// A [`Want`] of a type Clorus converts.
pub trait WantConverted<T> {
    fn want(&self) -> Result<T, Error>;
}

impl<T: FromCallback> WantConverted<T> for &&Want<T> {
    fn want(&self) -> Result<T, Error> {
        T::from_callback(self.value())
    }
}

/// A [`Want`] of a type that can be copied: a copy of a handle's value, as
/// a Clojure value is never consumed.
pub trait WantCopied<T> {
    fn want(&self) -> Result<T, Error>;
}

impl<T: Clone + 'static> WantCopied<T> for &Want<T> {
    fn want(&self) -> Result<T, Error> {
        let value = self.value();
        match slot_of::<T>(value.borrow()) {
            Some(slot) => Ok(slot.read()?.clone()),
            None => Err(Error::expected(&format!("a {}", std::any::type_name::<T>()), value.borrow())),
        }
    }
}

/// A [`Want`] of a type that cannot be copied (a UI toolkit's element
/// builder): the handle's value taken, as a method taking it by value takes
/// it.
pub trait WantTaken<T> {
    fn want(&self) -> Result<T, Error>;
}

impl<T: 'static> WantTaken<T> for Want<T> {
    fn want(&self) -> Result<T, Error> {
        let value = self.value();
        match slot_of::<T>(value.borrow()) {
            Some(slot) => slot.take(),
            None => Err(Error::expected(&format!("a {}", std::any::type_name::<T>()), value.borrow())),
        }
    }
}

/// A method of a bridge struct implementing a trait whose method returns
/// `impl Trait`, a hint naming its type `$ty`: as [`invoked!`], its value
/// wanted as a `$ty` (see [`Want`]).
#[macro_export]
macro_rules! invoked_as {
    ($ty:ty; $reified:expr, $name:expr $(, $arg:expr)* $(,)?) => {
        {
            #[allow(unused_imports)]
            use $crate::{WantConverted as _, WantCopied as _, WantTaken as _};
            let _lease = $crate::Lease::open();
            let reified = &$reified;
            let value = reified.invoke_value($name, &[$($crate::callback_arg($crate::arg_of!($arg))),*]);
            let wanted: $ty = reified.taken($name, (&&&$crate::Want::<$ty>::new(value)).want());
            wanted
        }
    };
}

/// A closure's value as a value of the type `ty` returns (never run): the
/// Clorus function `f` called with the closure's arguments, its value
/// converted, copied or taken (see [`Want`]). A closure returning such a
/// value lets `rustc` infer a type parameter its value settles (`V` of
/// `Entity<V>`), as a Rust closure's body does.
#[macro_export]
macro_rules! called_like {
    ($ty:expr; $f:expr $(, $arg:expr)* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::{WantConverted as _, WantCopied as _, WantTaken as _};
        let _lease = $crate::Lease::open();
        let function = &$f;
        let value = function.value_of(&[$($crate::callback_arg($crate::arg_of!($arg))),*]);
        let want = $crate::Want::like(value, $ty);
        function.taken((&&&want).want())
    }};
}

/// A method of a bridge struct implementing a trait: call the reify's
/// method `name` with the method's arguments, each as a Clorus value
/// (converted, or a handle), and give back its value as the trait's method
/// returns it.
#[macro_export]
macro_rules! invoked {
    ($reified:expr, $name:expr $(, $arg:expr)* $(,)?) => {
        {
            let _lease = $crate::Lease::open();
            $reified.invoke($name, &[$($crate::callback_arg($crate::arg_of!($arg))),*])
        }
    };
}

/// An argument of a closure, as the Clorus function it calls gets it: what
/// [`called!`] passes.
pub fn callback_arg(value: Result<Owned, Error>) -> Owned {
    value.unwrap_or_else(|error| throw(unsafe { Owned::from_raw(error.into_exception()) }))
}

/// What a closure returns, from the value of the Clorus function it calls.
/// As Clojure reads a function's value: a predicate's by truthiness, a
/// comparator's by its sign.
pub trait FromCallback: Sized {
    fn from_callback(value: Owned) -> Result<Self, Error>;
}

impl FromCallback for () {
    fn from_callback(_value: Owned) -> Result<Self, Error> {
        Ok(())
    }
}

impl FromCallback for bool {
    fn from_callback(value: Owned) -> Result<Self, Error> {
        Ok(unsafe { (api().truthy)(value.borrow().raw()) })
    }
}

impl FromCallback for std::cmp::Ordering {
    fn from_callback(value: Owned) -> Result<Self, Error> {
        match i64::from_clorus(value.borrow()) {
            Ok(n) => Ok(n.cmp(&0)),
            Err(_) => Err(Error::new(
                ErrorKind::Cast,
                format!("a comparator returns a negative, zero or positive integer, not {}", value.borrow().describe()),
            )),
        }
    }
}

macro_rules! from_callback_by_conversion {
    ($($t:ty),* $(,)?) => {$(
        impl FromCallback for $t {
            fn from_callback(value: Owned) -> Result<Self, Error> {
                <$t as FromClorus<'_>>::from_clorus(value.borrow())
            }
        }
    )*};
}

from_callback_by_conversion!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64, char, String, Keyword, Owned,
);

impl<T: for<'a> FromClorus<'a>> FromCallback for Option<T> {
    fn from_callback(value: Owned) -> Result<Self, Error> {
        <Option<T> as FromClorus<'_>>::from_clorus(value.borrow())
    }
}

impl<T: for<'a> FromClorus<'a>> FromCallback for Vec<T> {
    fn from_callback(value: Owned) -> Result<Self, Error> {
        <Vec<T> as FromClorus<'_>>::from_clorus(value.borrow())
    }
}

/// A closure's body: call the Clorus function `f` with the closure's
/// arguments, each as a Clorus value (converted, or a handle), and give
/// back its value as the closure returns it.
#[macro_export]
macro_rules! called {
    ($f:expr $(, $arg:expr)* $(,)?) => {{
        let _lease = $crate::Lease::open();
        $f.call_back(&[$($crate::callback_arg($crate::arg_of!($arg))),*])
    }};
}

/// Keep a panic's message for [`call`] to raise, instead of printing it:
/// Clorus reports it when the exception goes uncaught.
fn quiet_panics() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let message = match (info.payload().downcast_ref::<&str>(), info.payload().downcast_ref::<String>()) {
                (Some(s), _) => s.to_string(),
                (_, Some(s)) => s.clone(),
                _ => "a Rust panic".to_string(),
            };
            // A panic while an exception or a panic of a call unwinds:
            // Rust stops the program, as it does when unwinding reaches a
            // function that cannot unwind (a callback from C or
            // Objective-C, as GUI toolkits call). What was unwinding is
            // said, as no call will raise it.
            // Only while it unwinds: one Rust code caught and dropped (a
            // task pool keeping its threads) ends nothing.
            if let Some((unwinding, _)) = UNWINDING.with(|u| u.borrow_mut().take()).filter(|(_, alive)| alive.strong_count() > 0) {
                eprintln!(
                    "{}\n\nnote: this was raised in a function Rust called back from code that cannot pass it on (C or Objective-C code, as a GUI toolkit's), so it cannot reach the Clorus code that called Rust and the program stops; catch it in the function to go on",
                    unwinding.text()
                );
                // Ended as an uncaught exception ends a program, not by
                // the abort that follows, which the system reports as a
                // crash.
                std::process::exit(1);
            }
            // Outside a call, Clorus raises nothing: printed, as Rust does.
            if CATCHING.with(|c| c.get()) == 0 {
                previous(info);
                return;
            }
            let location = info.location().map(|l| format!(" (at {}:{})", l.file(), l.line())).unwrap_or_default();
            let kept = format!("panicked: {message}{location}");
            PANIC_MESSAGE.with(|m| *m.borrow_mut() = Some(kept));
        }));
    });
}

/// An argument of a call, as an adapter converts it for its parameter.
/// Made in the call's expression, it lives until the call has returned and
/// its result has been converted, and holds what its conversion borrowed:
/// a handle's value locked for a `&T` or `&mut T` parameter, or a `Vec` a
/// `&[T]` parameter points into.
pub struct Arg {
    raw: RawValue,
    position: usize,
    callee: &'static str,
    /// What conversions keep alive, their lifetimes erased: each borrows
    /// the argument's value, which the caller keeps alive for the call.
    held: RefCell<Vec<Box<dyn Held>>>,
}

/// Anything an [`Arg`] holds.
pub trait Held {}
impl<T: ?Sized> Held for T {}

impl Arg {
    /// The `position`th argument (from 1) of a call of `callee`.
    ///
    /// # Safety
    /// `raw` is a live value for the call.
    pub unsafe fn new(raw: RawValue, position: usize, callee: &'static str) -> Self {
        Arg { raw, position, callee, held: RefCell::new(Vec::new()) }
    }

    /// The argument's value.
    pub fn value<'b>(&'b self) -> Value<'b> {
        // SAFETY: live for the call (see `new`), which outlives `self`.
        unsafe { Value::from_raw(self.raw) }
    }

    /// Keep `held` until the call is over; `extended` is what it lends.
    fn hold<'b, H: 'b, R: ?Sized>(&'b self, held: H, lent: impl FnOnce(&H) -> &R) -> &'b R {
        let boxed = Box::new(held);
        let lent: *const R = lent(&boxed);
        let boxed: Box<dyn Held + 'b> = boxed;
        // SAFETY: what is held borrows only the argument's value, live for
        // the call; it is dropped with `self`, after every use of `lent`,
        // which `'b` (a borrow of `self`) bounds. Boxed, it does not move.
        let boxed: Box<dyn Held + 'static> = unsafe { std::mem::transmute(boxed) };
        self.held.borrow_mut().push(boxed);
        unsafe { &*lent }
    }

    /// Like [`Arg::hold`], lending mutably.
    fn hold_mut<'b, H: 'b, R: ?Sized>(&'b self, held: H, lent: impl FnOnce(&mut H) -> &mut R) -> &'b mut R {
        let mut boxed = Box::new(held);
        let lent: *mut R = lent(&mut boxed);
        let boxed: Box<dyn Held + 'b> = boxed;
        // SAFETY: as in `hold`; nothing else lends from this box.
        let boxed: Box<dyn Held + 'static> = unsafe { std::mem::transmute(boxed) };
        self.held.borrow_mut().push(boxed);
        unsafe { &mut *lent }
    }

    fn named(&self, error: Error) -> Error {
        match error {
            Error::New { kind, message } => {
                Error::New { kind, message: format!("{}: argument {}: {message}", self.callee, self.position) }
            }
            raised => raised,
        }
    }
}

impl Drop for Arg {
    fn drop(&mut self) {
        // Most recent first: a lock is released before what it locked.
        while let Some(held) = self.held.get_mut().pop() {
            drop(held);
        }
    }
}

/// A parameter's Rust type from an [`Arg`]: every [`FromClorus`] type, and
/// `&T`, `&mut T` and `&[T]`, which borrow through the argument.
pub trait FromArg<'b>: Sized {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error>;
}

macro_rules! from_arg_by_value {
    ($($t:ty),* $(,)?) => {$(
        impl<'b> FromArg<'b> for $t {
            fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
                <$t as FromClorus<'b>>::from_clorus(arg.value())
            }
        }
    )*};
}

from_arg_by_value!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64, bool, char,
    &'b str, String, Keyword, Owned,
);

/// A parameter taking the Clorus value itself.
impl<'b> FromArg<'b> for Value<'b> {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        Ok(arg.value())
    }
}

/// A `Cow<str>` parameter: the string's text, borrowed.
impl<'b> FromArg<'b> for std::borrow::Cow<'b, str> {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        <&'b str as FromClorus<'b>>::from_clorus(arg.value()).map(std::borrow::Cow::Borrowed)
    }
}

macro_rules! from_arg_generic {
    ($([$($p:tt)*] $t:ty),* $(,)?) => {$(
        impl<'b, $($p)*> FromArg<'b> for $t where $t: FromClorus<'b> {
            fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
                <$t as FromClorus<'b>>::from_clorus(arg.value())
            }
        }
    )*};
}

from_arg_generic!(
    [T] Option<T>,
    [T] Vec<T>,
    [T, S] HashSet<T, S>,
    [T] BTreeSet<T>,
    [K, V, S] HashMap<K, V, S>,
    [K, V] BTreeMap<K, V>,
    [A] (A,),
    [A, B] (A, B),
    [A, B, C] (A, B, C),
    [A, B, C, D] (A, B, C, D),
    [A, B, C, D, E] (A, B, C, D, E),
    [A, B, C, D, E, F] (A, B, C, D, E, F),
);

/// A `&[T]` parameter: the items, collected for the call.
impl<'b, T: FromClorus<'b> + 'b> FromArg<'b> for &'b [T] {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let items = <Vec<T> as FromClorus<'b>>::from_clorus(arg.value())?;
        Ok(arg.hold(items, |items| items.as_slice()))
    }
}

/// A Rust value an owned conversion makes for a `&T` parameter given a
/// Clorus value rather than a handle: `&String` given a string, `&Vec<i64>`
/// given a vector.
fn owned_for_reference<T: 'static>(value: Value<'_>) -> Option<Result<Box<T>, Error>> {
    fn as_t<T: 'static, U: 'static>(made: Result<U, Error>) -> Option<Result<Box<T>, Error>> {
        let made: Result<Box<dyn std::any::Any>, Error> = made.map(|u| Box::new(u) as Box<dyn std::any::Any>);
        Some(made.map(|any| any.downcast::<T>().expect("the type was checked")))
    }
    macro_rules! owned {
        ($($u:ty),*) => {$(
            if TypeId::of::<T>() == TypeId::of::<$u>() {
                return as_t::<T, $u>(<$u as FromClorus>::from_clorus(value));
            }
        )*};
    }
    owned!(String, Vec<String>, Vec<i64>, Vec<f64>, Vec<bool>, i64, f64, bool, char);
    #[cfg(feature = "serde")]
    owned!(data::Data);
    None
}

/// A `&T` parameter: a handle of a `T`, its value borrowed `&` for the call;
/// or, for a type with a Clojure meaning, a value converted for it.
impl<'b, T: 'static> FromArg<'b> for &'b T {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let value = arg.value();
        if let Some(slot) = slot_of::<T>(value) {
            let borrow = slot.read()?;
            return Ok(arg.hold(borrow, |borrow| &**borrow));
        }
        match owned_for_reference::<T>(value) {
            Some(made) => Ok(arg.hold(made?, |made| &**made)),
            None => Err(lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))),
        }
    }
}

/// A `&mut T` parameter: a handle of a `T`, its value borrowed `&mut` for
/// the call.
impl<'b, T: 'static> FromArg<'b> for &'b mut T {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let value = arg.value();
        let Some(slot) = slot_of::<T>(value) else {
            return Err(lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value)));
        };
        let borrow = slot.write()?;
        Ok(arg.hold_mut(borrow, |borrow| &mut **borrow))
    }
}

/// An argument converted for its parameter; an error names the call and
/// the argument.
pub fn arg_at<'b, T: FromArg<'b>>(arg: &'b Arg) -> Result<T, Error> {
    T::from_arg(arg).map_err(|error| arg.named(error))
}

/// An argument for a parameter taking a `T` by value, given a handle of a
/// `T` that cannot be copied: the value itself, as a method taking `self`
/// takes it, so the handle holds it no more and using it again says so.
pub fn taken<T: 'static>(arg: &Arg) -> Result<T, Error> {
    let value = arg.value();
    let taken = match slot_of::<T>(value) {
        Some(slot) => slot.take(),
        None => Err(lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))),
    };
    taken.map_err(|error| arg.named(error))
}

/// An argument for a parameter taking a `T` by value, given a handle of a
/// `T`: a copy of its value, as a Clojure value is never consumed.
pub fn cloned<'b, T: Clone + 'static>(arg: &'b Arg) -> Result<T, Error> {
    arg_at::<&T>(arg).map(T::clone)
}

/// A copy of the value a handle holds, of the type `ty` returns (never
/// run): a value of a type the program has passed where Rust takes any
/// type it converts from (`impl Into<Fill>` given an `Rgba`).
pub fn cloned_like<'b, T: Clone + 'static>(arg: &'b Arg, _ty: impl FnOnce() -> T) -> Result<T, Error> {
    cloned::<T>(arg)
}

/// Whether `raw` is a handle of the type `ty` returns (never run).
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn holds_like<T: 'static>(raw: RawValue, _ty: impl FnOnce() -> T) -> bool {
    slot_of::<T>(Value::from_raw(raw)).is_some()
}

/// A value of the type `ty` returns, for code type-checked and never run.
pub fn never_like<T>(_ty: impl FnOnce() -> T) -> T {
    unreachable!("names a type; never called")
}

/// An argument, converted for the parameter it is passed to.
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn arg<'a, T: FromClorus<'a>>(raw: RawValue) -> Result<T, Error> {
    T::from_clorus(Value::from_raw(raw))
}

// --- Futures ----------------------------------------------------------------

/// A future run for an async call: its output already sent where it goes.
pub type Task = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
/// The same, for a future that is not `Send`, run on the calling thread.
pub type LocalTask<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>>;

/// What runs the futures of async Rust calls. The default runs each on a
/// thread of its own; a bridge whose crates use tokio installs tokio's
/// runtime, as tokio's futures need (see [`set_executor`]).
#[derive(Clone, Copy)]
pub struct Executor {
    /// Run a task to its end, returning at once.
    pub spawn: fn(Task),
    /// Run a task to its end before returning.
    pub block_on: for<'a> fn(LocalTask<'a>),
    /// Run a call in the executor's context: tokio's, so a call creating a
    /// timer or a socket (`tokio::time::interval`) finds its runtime, as
    /// code under `#[tokio::main]` does.
    pub enter: fn(&mut dyn FnMut()),
}

static EXECUTOR: std::sync::OnceLock<Executor> = std::sync::OnceLock::new();

/// Install the executor async calls run on, once, when the bridge is
/// loaded, before any call is made: false when one is already installed.
pub fn set_executor(executor: Executor) -> bool {
    EXECUTOR.set(executor).is_ok()
}

/// Run async calls on one tokio runtime, started when the first is made:
/// for a bridge whose crates use tokio, whose futures need its runtime.
/// One per process, as every bridge library of it shares this crate.
#[cfg(feature = "tokio")]
pub fn run_on_tokio() {
    fn runtime() -> &'static tokio::runtime::Runtime {
        static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("clorus-tokio")
                .build()
                .expect("could not start tokio's runtime")
        })
    }
    set_executor(Executor {
        spawn: |task| {
            runtime().spawn(task);
        },
        block_on: |task| runtime().block_on(task),
        enter: |call| {
            let _context = runtime().enter();
            call()
        },
    });
}

fn executor() -> &'static Executor {
    EXECUTOR.get_or_init(|| Executor {
        spawn: |task| {
            std::thread::Builder::new()
                .name("clorus-async".to_string())
                .spawn(move || block_on(task))
                .expect("could not start a thread for an async call");
        },
        block_on: |task| block_on(task),
        enter: |call| call(),
    })
}

/// Run `future` to its end on this thread, parking it while it waits.
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = std::pin::pin!(future);
    let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::park();
    }
}

/// A future polled with panics caught: its output, or what it panicked
/// with, for [`call`] to raise.
struct CatchPanic<F>(F);

impl<F: std::future::Future> std::future::Future for CatchPanic<F> {
    type Output = std::thread::Result<F::Output>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        // SAFETY: the future is never moved out of its pin.
        let future = unsafe { self.map_unchecked_mut(|s| &mut s.0) };
        match catching(|| future.poll(cx)) {
            Ok(std::task::Poll::Ready(output)) => std::task::Poll::Ready(Ok(output)),
            Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
            Err(payload) => std::task::Poll::Ready(Err(payload)),
        }
    }
}

/// The Clorus value of a future's outcome: its output, converted, or the
/// exception its `Err`, its panic or a Clorus exception through it is.
fn outcome<T>(output: std::thread::Result<T>, convert: dispatch::Convert<T>) -> RawValue {
    call(move || match output {
        Ok(output) => convert(output),
        Err(payload) => rethrow(payload),
    })
}

/// Whether a future's Clorus side cancelled it, and the waker of the task
/// running it, to wake when it is.
#[derive(Default)]
struct Cancelled {
    cancelled: std::sync::atomic::AtomicBool,
    waker: std::sync::Mutex<Option<std::task::Waker>>,
}

impl Cancelled {
    /// The hook the runtime calls on `future-cancel`: it sets the flag and
    /// wakes the task, whose next poll ends it.
    fn hook(this: &std::sync::Arc<Self>) -> CancelHook {
        unsafe extern "C" fn call(data: *mut c_void) {
            let this = &*(data as *const Cancelled);
            this.cancelled.store(true, Ordering::SeqCst);
            if let Some(waker) = this.waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                waker.wake();
            }
        }
        unsafe extern "C" fn release(data: *mut c_void) {
            drop(std::sync::Arc::from_raw(data as *const Cancelled));
        }
        CancelHook { call, drop: release, data: std::sync::Arc::into_raw(this.clone()) as *mut c_void }
    }
}

/// A future that ends, unfinished (None), once it is cancelled: dropping
/// what it runs, as Rust cancels a future.
struct Cancellable<F> {
    future: F,
    cancelled: std::sync::Arc<Cancelled>,
}

impl<F: std::future::Future> std::future::Future for Cancellable<F> {
    type Output = Option<F::Output>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        // SAFETY: the future is never moved out of its pin.
        let this = unsafe { self.get_unchecked_mut() };
        let cancelled = || this.cancelled.cancelled.load(Ordering::SeqCst);
        if cancelled() {
            return std::task::Poll::Ready(None);
        }
        *this.cancelled.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        // Cancelled while the waker was stored: the hook found none to wake.
        if cancelled() {
            return std::task::Poll::Ready(None);
        }
        let future = unsafe { std::pin::Pin::new_unchecked(&mut this.future) };
        future.poll(cx).map(Some)
    }
}

/// A pending Clorus future, completed with `future`'s outcome once it is
/// done, as the executor runs it; `future-cancel` drops `future`.
pub fn spawn_future<F>(future: F, convert: dispatch::Convert<F::Output>) -> Owned
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    // SAFETY: the runtime returns a new future, owned.
    let pending = unsafe { Owned::from_raw((api().future_pending)()) };
    let cancelled = std::sync::Arc::new(Cancelled::default());
    unsafe { (api().future_on_cancel)(pending.borrow().raw(), Cancelled::hook(&cancelled)) };
    let completion = Completion(pending.clone());
    let future = Cancellable { future: CatchPanic(future), cancelled };
    (executor().spawn)(Box::pin(async move {
        match future.await {
            Some(output) => completion.complete(outcome(output, convert)),
            // Cancelled: the Clorus future says so already.
            None => drop(completion),
        }
    }));
    pending
}

/// A Rust `Stream` returned to Clorus: Clojure walks it as it walks a
/// blocking channel, pulling an item only when asked for one, so nothing is
/// read ahead and a slow reader slows the stream. It is an `Iterator`, each
/// step pulling one item on the executor, so `seq`, `doseq`, `into`,
/// transducers and `onto-chan!!` take it; `(.next s)` is the next item as a
/// Clorus future, nil at the end, as a closed channel gives; `(.close s)`
/// drops the stream, which cancels it, as `with-open` does. The value is a
/// handle on the one stream, as a reader is: each `seq` of it goes on from
/// where the last stopped, as `line-seq` of a reader does. Read it from one
/// place at a time: a stream wakes only the last reader that polled it.
#[cfg(feature = "serde")]
pub mod data;

#[cfg(feature = "streams")]
pub mod streams {
    use futures_core::Stream;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    pub struct Streamed<S> {
        stream: Arc<Mutex<Option<Pin<Box<S>>>>>,
    }

    /// Another handle on the same stream.
    impl<S> Clone for Streamed<S> {
        fn clone(&self) -> Self {
            Streamed { stream: self.stream.clone() }
        }
    }

    impl<S: Stream> Streamed<S> {
        pub fn new(stream: S) -> Self {
            Streamed { stream: Arc::new(Mutex::new(Some(Box::pin(stream)))) }
        }

        /// The next item as a future: None at the end, or once closed.
        pub fn next(&self) -> impl std::future::Future<Output = Option<S::Item>> + Send + 'static
        where
            S: Send + 'static,
            S::Item: Send,
        {
            let stream = self.stream.clone();
            std::future::poll_fn(move |cx| poll_item(&stream, cx))
        }

        /// Drop the stream: what it holds goes, and it has no more items.
        pub fn close(&self) {
            let stream = self.stream.lock().unwrap_or_else(|e| e.into_inner()).take();
            drop(stream);
        }
    }

    /// Poll the stream once, holding its lock only while it is polled.
    fn poll_item<S: Stream>(stream: &Mutex<Option<Pin<Box<S>>>>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        match stream.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            Some(stream) => stream.as_mut().poll_next(cx),
            None => Poll::Ready(None),
        }
    }

    impl<S: Stream> Iterator for Streamed<S> {
        type Item = S::Item;
        /// The next item, pulled on the executor (tokio's when the crates
        /// use tokio), the calling thread waiting for it.
        fn next(&mut self) -> Option<S::Item> {
            let mut item = None;
            let stream = &self.stream;
            (super::executor().block_on)(Box::pin(async {
                item = std::future::poll_fn(|cx| poll_item(stream, cx)).await;
            }));
            item
        }
    }
}

/// A pending future, completed from the thread its task ends on.
struct Completion(Owned);

// SAFETY: a Clorus value may be used from any thread.
unsafe impl Send for Completion {}

impl Completion {
    /// Complete it with `raw`, which this takes.
    fn complete(self, raw: RawValue) {
        unsafe {
            (api().future_complete)(self.0.borrow().raw(), raw);
            (api().release)(raw);
        }
    }
}

/// A Clorus future done with `future`'s outcome, run to its end here.
pub fn run_future<F: std::future::Future>(future: F, convert: dispatch::Convert<F::Output>) -> Owned {
    let mut output = None;
    (executor().block_on)(Box::pin(async {
        output = Some(CatchPanic(future).await);
    }));
    let output = output.expect("block_on runs a task to its end");
    // SAFETY: the runtime returns a new future, owned.
    let done = unsafe { Owned::from_raw((api().future_pending)()) };
    Completion(done.clone()).complete(outcome(output, convert));
    done
}

// --- Returning any value -------------------------------------------------------

/// How an adapter returns what a Rust call returned: converted when its type
/// has a Clojure meaning (`IntoClorus`), else as a handle whose class has the
/// type's `Display`, `Debug`, `PartialEq`, `Hash` and `PartialOrd` where it
/// implements them. The choice is made by `rustc` for the call's concrete
/// type (autoref dispatch: the more specific impl is found first), so it
/// needs no specialization.
///
/// It is a `match`, so the call's temporaries (its [`Arg`]s, holding what
/// they borrowed) live until what it returned is converted: a `&str` or
/// `&T` borrowed from an argument is copied while still borrowed.
///
/// A future (an `async fn`'s value) is returned as a Clorus future, its
/// output returned as [`returned_now!`] returns a value once it is ready:
/// one that is `Send + 'static` runs on the [`Executor`], the call
/// returning at once; another runs to its end on the calling thread.
#[macro_export]
macro_rules! returned {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{FutureLocal as _, FutureNo as _, FutureSend as _};
                match (&&&$crate::dispatch::Stage::new(value)).stage_future(|output| $crate::returned_now!(output)) {
                    Ok(value) => $crate::returned_now!(value),
                    Err(future) => Ok(future),
                }
            }
        }
    };
}

/// What [`returned!`] does with a value that is not a future.
#[macro_export]
#[doc(hidden)]
macro_rules! returned_now {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{
                    CompareNo as _, CompareYes as _, DebugNo as _, DebugYes as _, DisplayNo as _,
                    DisplayYes as _, EqNo as _, EqYes as _, HashNo as _, HashYes as _, OptionNo as _,
                    OptionYes as _, OwnedNo as _, OwnedYes as _, ResultNo as _, ResultYes as _, StepNo as _,
                    StepYes as _, StreamNo as _, StreamYes as _, SyncNo as _, SyncYes as _, ViaBound as _,
                    ViaInto as _, ViaShared as _,
                };
                // A stream, as a value Clorus walks as a seq.
                let value = (&$crate::dispatch::Stage::new(value)).stage_stream();
                // The end of an iterator's items is said as such; an `Err`
                // is raised, as an exception saying its `Display` and
                // holding the error; `None`
                // is nil; a reference is to a copy of what it refers to;
                // what is left is returned as any value is.
                let value = match (&$crate::dispatch::Stage::new(value)).stage_step() {
                    Some(value) => value,
                    None => return Ok($crate::end()),
                };
                let value = match (&$crate::dispatch::Stage::new(value)).stage_result() {
                    Ok(value) => value,
                    Err(error) => {
                        let message = error.to_string();
                        return Err($crate::Error::returned(message, $crate::value_of!(error)?));
                    }
                };
                let value = match (&$crate::dispatch::Stage::new(value)).stage_option() {
                    Some(value) => value,
                    None => return $crate::IntoClorus::into_clorus(()),
                };
                // An `Err` an `Option` held (a stream's next item).
                let value = match (&$crate::dispatch::Stage::new(value)).stage_result() {
                    Ok(value) => value,
                    Err(error) => {
                        let message = error.to_string();
                        return Err($crate::Error::returned(message, $crate::value_of!(error)?));
                    }
                };
                $crate::value_of!(value)
            }
        }
    };
}

/// A Rust value as a Clorus value, as [`returned!`] returns what is left
/// of a call's value (and an `Err`'s error): a reference is to a copy of
/// what it refers to; converted when its type has a Clojure meaning, else a
/// handle.
#[macro_export]
#[doc(hidden)]
macro_rules! value_of {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{
                    CompareNo as _, CompareYes as _, DebugNo as _, DebugYes as _, DisplayNo as _,
                    DisplayYes as _, EqNo as _, EqYes as _, HashNo as _, HashYes as _, OwnedNo as _,
                    OwnedYes as _, SyncNo as _, SyncYes as _, ViaBound as _, ViaInto as _, ViaShared as _,
                };
                let value = (&$crate::dispatch::Stage::new(value)).stage_owned();
                let probe = $crate::dispatch::Probe::of(&value);
                let parts = $crate::dispatch::ClassParts {
                    display: (&probe).display_fn(),
                    debug: (&probe).debug_fn(),
                    eq: (&probe).eq_fn(),
                    hash: (&probe).hash_fn(),
                    compare: (&probe).compare_fn(),
                    sync: (&probe).is_sync(),
                };
                (&&$crate::dispatch::Ret::new(value)).into_clorus_value(parts)
            }
        }
    };
}

/// A value Rust passes Clorus code (a closure's argument, a reify's
/// method's), as [`value_of!`] makes one, except that a reference to a
/// value that cannot be copied is lent: a handle reaching it only while
/// the call into Clorus runs (see [`Lease`]).
#[macro_export]
macro_rules! arg_of {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{
                    ArgAs as _, ArgCopied as _, ArgLent as _, CompareNo as _, CompareYes as _, DebugNo as _,
                    DebugYes as _, DisplayNo as _, DisplayYes as _, EqNo as _, EqYes as _, HashNo as _,
                    HashYes as _, ProbeAs as _, ProbeLent as _, SyncNo as _, SyncYes as _, ViaBound as _,
                    ViaInto as _, ViaLent as _, ViaShared as _,
                };
                let value = (&&&$crate::dispatch::Stage::new(value)).stage_arg();
                let probe = (&value).probe();
                let parts = $crate::dispatch::ClassParts {
                    display: (&probe).display_fn(),
                    debug: (&probe).debug_fn(),
                    eq: (&probe).eq_fn(),
                    hash: (&probe).hash_fn(),
                    compare: (&probe).compare_fn(),
                    sync: (&probe).is_sync(),
                };
                (&&$crate::dispatch::Ret::new(value)).into_clorus_value(parts)
            }
        }
    };
}

/// The value [`returned!`] makes a Clorus value of, for code that is
/// type-checked and never run: what is left once an `Err` is raised, `None`
/// is nil and a reference is copied.
#[macro_export]
macro_rules! returned_type {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{
                    FutureOutput as _, NotFutureOutput as _, OptionNo as _, OptionYes as _, OwnedNo as _, OwnedYes as _,
                    ResultNo as _, ResultYes as _, StepNo as _, StepYes as _, StreamNo as _, StreamYes as _,
                };
                // A future's value is its output's, as `deref` gives it.
                let value = (&$crate::dispatch::Stage::new(value)).stage_output();
                // A stream's is the value Clorus walks it as.
                let value = (&$crate::dispatch::Stage::new(value)).stage_stream();
                let value = match (&$crate::dispatch::Stage::new(value)).stage_step() {
                    Some(value) => value,
                    None => unreachable!(),
                };
                let value = match (&$crate::dispatch::Stage::new(value)).stage_result() {
                    Ok(value) => value,
                    Err(_) => unreachable!(),
                };
                let value = match (&$crate::dispatch::Stage::new(value)).stage_option() {
                    Some(value) => value,
                    None => unreachable!(),
                };
                let value = match (&$crate::dispatch::Stage::new(value)).stage_result() {
                    Ok(value) => value,
                    Err(_) => unreachable!(),
                };
                (&$crate::dispatch::Stage::new(value)).stage_owned()
            }
        }
    };
}

/// What [`returned!`] makes of a value, as a type `rustc` names in an
/// error: `Handle<T>` for a handle of `T`, `Converted` for Clorus data.
#[macro_export]
macro_rules! returned_witness {
    ($value:expr) => {{
        #[allow(unused_imports)]
        use $crate::dispatch::{ViaBound as _, ViaInto as _, ViaShared as _};
        (&&$crate::dispatch::Ret::new($crate::returned_type!($value))).witness()
    }};
}

/// What [`returned!`] expands to use. Each capability has two traits with
/// one method name: `…Yes`, implemented on `Probe<T>` when `T` has the
/// trait, and `…No`, on `&Probe<T>` for any `T`. Called on `&Probe<T>`,
/// the method resolves to `…Yes` when it applies, as it needs no autoref.
pub mod dispatch {
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex;

    pub struct Probe<T>(PhantomData<fn() -> T>);

    impl<T> Probe<T> {
        pub fn of(_: &T) -> Self {
            Probe(PhantomData)
        }
    }

    pub type TextFn = unsafe extern "C" fn(*mut c_void, *mut c_void, WriteFn);

    macro_rules! capability {
        ($yes:ident, $no:ident, $method:ident, $ty:ty, $bound:path, $f:ident) => {
            pub trait $yes {
                fn $method(&self) -> Option<$ty>;
            }
            impl<T: $bound> $yes for Probe<T> {
                fn $method(&self) -> Option<$ty> {
                    Some(super::$f::<T>)
                }
            }
            pub trait $no {
                fn $method(&self) -> Option<$ty>;
            }
            impl<T> $no for &Probe<T> {
                fn $method(&self) -> Option<$ty> {
                    None
                }
            }
        };
    }

    capability!(DisplayYes, DisplayNo, display_fn, TextFn, std::fmt::Display, display_of);
    capability!(DebugYes, DebugNo, debug_fn, TextFn, std::fmt::Debug, debug_of);
    capability!(EqYes, EqNo, eq_fn, unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool, PartialEq, eq_of);
    capability!(HashYes, HashNo, hash_fn, unsafe extern "C" fn(*mut c_void) -> u64, Hash, hash_of);
    capability!(CompareYes, CompareNo, compare_fn, unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32, PartialOrd, compare_of);

    pub trait SyncYes {
        fn is_sync(&self) -> bool;
    }
    impl<T: Sync> SyncYes for Probe<T> {
        fn is_sync(&self) -> bool {
            true
        }
    }
    pub trait SyncNo {
        fn is_sync(&self) -> bool;
    }
    impl<T> SyncNo for &Probe<T> {
        fn is_sync(&self) -> bool {
            false
        }
    }

    /// A value being unwrapped, by stages, before it is returned.
    pub struct Stage<T>(Cell<Option<T>>);

    impl<T> Stage<T> {
        pub fn new(value: T) -> Self {
            Stage(Cell::new(Some(value)))
        }

        fn take(&self) -> T {
            self.0.take().expect("a staged value is unwrapped once")
        }
    }

    /// How [`returned!`] returns a future's output once it is ready.
    pub type Convert<T> = fn(T) -> Result<Owned, Error>;

    /// A future that is `Send + 'static`: spawned on the executor, the call
    /// returning a pending Clorus future (the `Err`). Implemented on
    /// `&&Stage`, so found before the two below (called on `&&&Stage`).
    pub trait FutureSend {
        type Out;
        type Output;
        fn stage_future(&self, convert: Convert<Self::Output>) -> Result<Self::Out, Owned>;
    }

    impl<F: std::future::Future + Send + 'static> FutureSend for &&Stage<F>
    where
        F::Output: Send + 'static,
    {
        type Out = NotAFuture;
        type Output = F::Output;
        fn stage_future(&self, convert: Convert<F::Output>) -> Result<NotAFuture, Owned> {
            Err(crate::spawn_future(self.take(), convert))
        }
    }

    /// Any other future: run to its end here, the call returning a Clorus
    /// future already done.
    pub trait FutureLocal {
        type Out;
        type Output;
        fn stage_future(&self, convert: Convert<Self::Output>) -> Result<Self::Out, Owned>;
    }

    impl<F: std::future::Future> FutureLocal for &Stage<F> {
        type Out = NotAFuture;
        type Output = F::Output;
        fn stage_future(&self, convert: Convert<F::Output>) -> Result<NotAFuture, Owned> {
            Err(crate::run_future(self.take(), convert))
        }
    }

    /// What is not a future, returned as it is.
    pub trait FutureNo {
        type Out;
        type Output;
        fn stage_future(&self, convert: Convert<Self::Output>) -> Result<Self::Out, Owned>;
    }

    impl<T> FutureNo for Stage<T> {
        type Out = T;
        type Output = NotAFuture;
        fn stage_future(&self, _: Convert<NotAFuture>) -> Result<T, Owned> {
            Ok(self.take())
        }
    }

    /// The value a future stage passes on when it took the future: none is.
    pub enum NotAFuture {}

    impl IntoClorus for NotAFuture {
        fn into_clorus(self) -> Result<Owned, Error> {
            match self {}
        }
    }

    /// For [`returned_type!`]: a future's output, for code that is never
    /// run; what is not a future, itself.
    pub trait FutureOutput {
        type Out;
        fn stage_output(&self) -> Self::Out;
    }

    impl<F: std::future::Future> FutureOutput for Stage<F> {
        type Out = F::Output;
        fn stage_output(&self) -> F::Output {
            unreachable!("a type is only named")
        }
    }

    pub trait NotFutureOutput {
        type Out;
        fn stage_output(&self) -> Self::Out;
    }

    impl<T> NotFutureOutput for &Stage<T> {
        type Out = T;
        fn stage_output(&self) -> T {
            self.take()
        }
    }

    pub trait StepYes {
        type Out;
        fn stage_step(&self) -> Option<Self::Out>;
    }

    impl<T> StepYes for Stage<crate::clojure::Step<T>> {
        type Out = T;
        fn stage_step(&self) -> Option<T> {
            match self.take() {
                crate::clojure::Step::Item(item) => Some(item),
                crate::clojure::Step::End => None,
            }
        }
    }

    pub trait StepNo {
        type Out;
        fn stage_step(&self) -> Option<Self::Out>;
    }

    impl<T> StepNo for &Stage<T> {
        type Out = T;
        fn stage_step(&self) -> Option<T> {
            Some(self.take())
        }
    }

    /// A `Result`: its `Err` is returned as a value of its own, for the
    /// exception to hold.
    pub trait ResultYes {
        type Out;
        type Err: std::fmt::Display;
        fn stage_result(&self) -> Result<Self::Out, Self::Err>;
    }

    impl<T, E: std::fmt::Display> ResultYes for Stage<Result<T, E>> {
        type Out = T;
        type Err = E;
        fn stage_result(&self) -> Result<T, E> {
            self.take()
        }
    }

    pub trait ResultNo {
        type Out;
        type Err: std::fmt::Display;
        fn stage_result(&self) -> Result<Self::Out, Self::Err>;
    }

    impl<T> ResultNo for &Stage<T> {
        type Out = T;
        type Err = NoError;
        fn stage_result(&self) -> Result<T, NoError> {
            Ok(self.take())
        }
    }

    /// The error of a call returning no `Result`: never made. An ordinary
    /// type, not `Infallible`, so the `Err` arm that converts it still
    /// type-checks as any other.
    pub struct NoError;

    impl std::fmt::Display for NoError {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            Ok(())
        }
    }

    impl IntoClorus for NoError {
        fn into_clorus(self) -> Result<Owned, Error> {
            ().into_clorus()
        }
    }

    /// A `Stream` (with the `streams` feature): returned as a
    /// [`crate::streams::Streamed`], which Clorus walks as a seq.
    pub trait StreamYes {
        type Out;
        fn stage_stream(&self) -> Self::Out;
    }

    #[cfg(feature = "streams")]
    impl<S: futures_core::Stream + Send + 'static> StreamYes for Stage<S> {
        type Out = crate::streams::Streamed<S>;
        fn stage_stream(&self) -> Self::Out {
            crate::streams::Streamed::new(self.take())
        }
    }

    pub trait StreamNo {
        type Out;
        fn stage_stream(&self) -> Self::Out;
    }

    impl<T> StreamNo for &Stage<T> {
        type Out = T;
        fn stage_stream(&self) -> T {
            self.take()
        }
    }

    pub trait OptionYes {
        type Out;
        fn stage_option(&self) -> Option<Self::Out>;
    }

    impl<T> OptionYes for Stage<Option<T>> {
        type Out = T;
        fn stage_option(&self) -> Option<T> {
            self.take()
        }
    }

    pub trait OptionNo {
        type Out;
        fn stage_option(&self) -> Option<Self::Out>;
    }

    impl<T> OptionNo for &Stage<T> {
        type Out = T;
        fn stage_option(&self) -> Option<T> {
            Some(self.take())
        }
    }

    pub trait OwnedYes {
        type Out;
        fn stage_owned(&self) -> Self::Out;
    }

    impl<T: Clone> OwnedYes for Stage<&T> {
        type Out = T;
        fn stage_owned(&self) -> T {
            self.take().clone()
        }
    }

    impl<T: Clone> OwnedYes for Stage<&mut T> {
        type Out = T;
        fn stage_owned(&self) -> T {
            self.take().clone()
        }
    }

    pub trait OwnedNo {
        type Out;
        fn stage_owned(&self) -> Self::Out;
    }

    impl<T> OwnedNo for &Stage<T> {
        type Out = T;
        fn stage_owned(&self) -> T {
            self.take()
        }
    }

    // An argument Rust passes Clorus code (`value_of!`), called on
    // `&&&Stage`: a `&` of a `Clone` value, and a `&mut` of one Clorus
    // converts, are copied (`ArgCopied`, on `&&Stage`); any other reference
    // is lent (`ArgLent`, on `&Stage`); a value is itself (`ArgAs`, on
    // `Stage`).

    /// A reference lent to Clorus code for the call (see `Lease`).
    pub struct Lent<T> {
        value: *mut T,
        mutable: bool,
    }

    pub trait ArgCopied {
        type Out;
        fn stage_arg(&self) -> Self::Out;
    }

    impl<T: Clone> ArgCopied for &&Stage<&T> {
        type Out = T;
        fn stage_arg(&self) -> T {
            self.take().clone()
        }
    }

    /// A `&mut` of a value Clorus converts (a number, a string, a
    /// collection) is copied, as Clojure code cannot change it; one of any
    /// other value is lent (`ArgLent`), so its methods change Rust's value.
    impl<T: Clone + IntoClorus> ArgCopied for &&Stage<&mut T> {
        type Out = T;
        fn stage_arg(&self) -> T {
            self.take().clone()
        }
    }

    pub trait ArgLent {
        type Out;
        fn stage_arg(&self) -> Self::Out;
    }

    impl<T> ArgLent for &Stage<&T> {
        type Out = Lent<T>;
        fn stage_arg(&self) -> Lent<T> {
            Lent { value: self.take() as *const T as *mut T, mutable: false }
        }
    }

    impl<T> ArgLent for &Stage<&mut T> {
        type Out = Lent<T>;
        fn stage_arg(&self) -> Lent<T> {
            Lent { value: self.take() as *mut T, mutable: true }
        }
    }

    pub trait ArgAs {
        type Out;
        fn stage_arg(&self) -> Self::Out;
    }

    impl<T> ArgAs for Stage<T> {
        type Out = T;
        fn stage_arg(&self) -> T {
            self.take()
        }
    }

    /// What a staged argument's class is probed as: a lent value's type,
    /// else the argument's (called on `&value`).
    pub trait ProbeLent {
        type Of;
        fn probe(&self) -> Probe<Self::Of>;
    }

    impl<T> ProbeLent for Lent<T> {
        type Of = T;
        fn probe(&self) -> Probe<T> {
            Probe(PhantomData)
        }
    }

    pub trait ProbeAs {
        type Of;
        fn probe(&self) -> Probe<Self::Of>;
    }

    impl<V> ProbeAs for &V {
        type Of = V;
        fn probe(&self) -> Probe<V> {
            Probe(PhantomData)
        }
    }

    /// What a handle's class says of its type beyond how to drop it.
    pub struct ClassParts {
        pub display: Option<TextFn>,
        pub debug: Option<TextFn>,
        pub eq: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool>,
        pub hash: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
        pub compare: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
        /// Whether threads may share `&` borrows of it at once.
        pub sync: bool,
    }

    /// The value a call returned, to convert once.
    pub struct Ret<T>(Cell<Option<T>>);

    impl<T> Ret<T> {
        pub fn new(value: T) -> Self {
            Ret(Cell::new(Some(value)))
        }

        fn take(&self) -> T {
            self.0.take().expect("a returned value is converted once")
        }
    }

    // Called on `&&Ret<T>`: `ViaInto` (on `&Ret`) applies first, then
    // `ViaShared` (on `&&Ret`), then `ViaBound` (on `Ret`).

    /// A value [`returned!`] converts to Clorus data.
    pub struct Converted;
    /// A value [`returned!`] holds as a handle of `T`.
    pub struct Handle<T>(PhantomData<T>);

    pub trait ViaInto {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
        fn witness(&self) -> Converted;
    }

    impl<T: IntoClorus> ViaInto for &Ret<T> {
        fn into_clorus_value(&self, _parts: ClassParts) -> Result<Owned, Error> {
            self.take().into_clorus()
        }
        fn witness(&self) -> Converted {
            Converted
        }
    }

    /// A handle of a lent reference (on `&Ret`, beside `ViaInto`, which
    /// `Lent` is not).
    pub trait ViaLent {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
        fn witness(&self) -> Handle<Self::Of>;
        type Of;
    }

    impl<T> ViaLent for &Ret<Lent<T>> {
        type Of = T;
        fn witness(&self) -> Handle<T> {
            Handle(PhantomData)
        }
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
            let lent = self.take();
            Ok(unsafe { handle(Slot::lent(lent.value, lent.mutable), class_of::<T>(parts)) })
        }
    }

    /// A handle any thread may use: the type is `Send`.
    pub trait ViaShared {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
        fn witness(&self) -> Handle<Self::Of>;
        type Of;
    }

    impl<T: Send + 'static> ViaShared for &&Ret<T> {
        type Of = T;
        fn witness(&self) -> Handle<T> {
            Handle(PhantomData)
        }
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
            let sync = parts.sync;
            Ok(unsafe { handle(Slot::shared(self.take(), sync), class_of::<T>(parts)) })
        }
    }

    /// A handle that stays on this thread: the type is not `Send`.
    pub trait ViaBound {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
        fn witness(&self) -> Handle<Self::Of>;
        type Of;
    }

    impl<T: 'static> ViaBound for Ret<T> {
        type Of = T;
        fn witness(&self) -> Handle<T> {
            Handle(PhantomData)
        }
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
            Ok(unsafe { handle(Slot::bound(self.take()), class_of::<T>(parts)) })
        }
    }

    /// The one class of `T` in this library, made on first use.
    pub fn class_of<T>(parts: ClassParts) -> &'static HandleClass {
        static CLASSES: Mutex<Vec<(u64, &'static HandleClass)>> = Mutex::new(Vec::new());
        let key = type_key::<T>();
        let mut classes = CLASSES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, class)) = classes.iter().find(|(k, _)| *k == key) {
            return class;
        }
        let name = std::any::type_name::<T>();
        let class: &'static HandleClass = Box::leak(Box::new(HandleClass {
            abi_version: ABI_VERSION,
            type_key: key,
            name: name.as_ptr(),
            name_len: name.len(),
            drop: drop_slot::<T>,
            display: parts.display,
            debug: parts.debug,
            eq: parts.eq,
            hash: parts.hash,
            compare: parts.compare,
        }));
        classes.push((key, class));
        class
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What reaching it failed with.
    fn refused<R>(result: Result<R, Error>) -> String {
        match result {
            Err(Error::New { message, .. }) => message,
            _ => "reached".to_string(),
        }
    }

    #[test]
    fn a_lent_value_is_reached_while_its_call_runs_and_gone_after() {
        let mut n = 41_i64;
        let lease = Lease::open();
        let slot = Slot::lent(&mut n as *mut i64, true);
        *slot.write().unwrap() += 1;
        assert_eq!(*slot.read().unwrap(), 42);
        assert!(refused(slot.take()).contains("cannot take it by value"));
        drop(lease);
        assert!(refused(slot.read()).contains("by a call that has returned"));
        assert_eq!(n, 42);
    }

    #[test]
    fn a_value_lent_by_shared_reference_cannot_be_changed() {
        let n = 7_i64;
        let _lease = Lease::open();
        let slot = Slot::lent(&n as *const i64 as *mut i64, false);
        assert_eq!(*slot.read().unwrap(), 7);
        assert!(refused(slot.write()).contains("lent as &"));
    }

    #[test]
    fn leases_nest_and_one_lent_outside_any_is_gone_at_once() {
        let (mut a, mut b) = (1_i64, 2_i64);
        let outer = Lease::open();
        let first = Slot::lent(&mut a as *mut i64, true);
        let inner = Lease::open();
        let second = Slot::lent(&mut b as *mut i64, true);
        drop(inner);
        assert!(refused(second.read()).contains("returned"));
        assert_eq!(*first.read().unwrap(), 1);
        drop(outer);
        assert!(refused(first.read()).contains("returned"));
        let mut c = 3_i64;
        assert!(refused(Slot::lent(&mut c as *mut i64, true).read()).contains("returned"));
    }
}
