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
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::hash::{BuildHasher, Hash, Hasher};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicPtr, Ordering};

/// The version of [`Api`] and [`HandleClass`] this crate is built for. A
/// bridge library and the runtime that loads it must agree on it.
pub const ABI_VERSION: u32 = 1;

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

/// Why a conversion or call failed: an exception for Clorus to throw.
#[derive(Debug)]
pub enum Error {
    /// An error of `kind`, saying `message`.
    New { kind: ErrorKind, message: String },
    /// An exception Clorus raised (realizing a lazy seq, say), to rethrow.
    Raised(Owned),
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

    /// The exception value, owned.
    pub fn into_exception(self) -> RawValue {
        match self {
            Error::Raised(exception) => exception.into_raw(),
            Error::New { kind, message } => unsafe {
                let nil = (api().nil)();
                (api().exception)(kind as u32, message.as_ptr(), message.len(), nil)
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
                let mut items: Vec<Value<'a>> = Vec::with_capacity(LEN);
                if value.kind() != Kind::Vector && value.kind() != Kind::Seq {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                value.each_item(|item| {
                    items.push(unsafe { Value::from_raw(item.raw) });
                    Ok(())
                })?;
                if items.len() != LEN {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                Ok(($($name::from_clorus(items[$index])?,)+))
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
pub fn type_key<T: 'static>() -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    TypeId::of::<T>().hash(&mut hasher);
    hasher.finish()
}

/// A Clorus value holding `object`, of `class` (`class` describes `T`).
///
/// # Safety
/// `class` describes `T`: its `drop` drops a `Box<T>`.
pub unsafe fn handle<T: Send + Sync + 'static>(object: T, class: &'static HandleClass) -> Owned {
    let object = Box::into_raw(Box::new(object)) as *mut c_void;
    Owned::from_raw((api().handle)(object, class))
}

/// The `T` a handle holds, borrowed from it, when it holds one.
pub fn handle_ref<'a, T: 'static>(value: Value<'a>) -> Option<&'a T> {
    let object = unsafe { (api().handle_of)(value.raw, type_key::<T>()) };
    (!object.is_null()).then(|| unsafe { &*(object as *const T) })
}

/// The `drop` of a [`HandleClass`] for `T`.
///
/// # Safety
/// `object` is a `Box<T>` made by [`handle`].
pub unsafe extern "C" fn drop_box<T>(object: *mut c_void) {
    drop(Box::from_raw(object as *mut T));
}

/// Write `text` to `write`: what a class's `display` and `debug` do.
///
/// # Safety
/// `write` and `context` are the runtime's.
pub unsafe fn write_text(context: *mut c_void, write: WriteFn, text: &str) {
    write(context, text.as_ptr(), text.len());
}

/// The `display` of a [`HandleClass`] for a `T: Display`.
///
/// # Safety
/// `object` is a `T` held by a handle.
pub unsafe extern "C" fn display_of<T: std::fmt::Display>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    write_text(context, write, &(*(object as *const T)).to_string());
}

/// The `debug` of a [`HandleClass`] for a `T: Debug`.
///
/// # Safety
/// `object` is a `T` held by a handle.
pub unsafe extern "C" fn debug_of<T: std::fmt::Debug>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    write_text(context, write, &format!("{:?}", &*(object as *const T)));
}

/// The `eq` of a [`HandleClass`] for a `T: PartialEq`.
///
/// # Safety
/// Both are `T`s held by handles.
pub unsafe extern "C" fn eq_of<T: PartialEq>(a: *mut c_void, b: *mut c_void) -> bool {
    *(a as *const T) == *(b as *const T)
}

/// The `hash` of a [`HandleClass`] for a `T: Hash`.
///
/// # Safety
/// `object` is a `T` held by a handle.
pub unsafe extern "C" fn hash_of<T: Hash>(object: *mut c_void) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (*(object as *const T)).hash(&mut hasher);
    hasher.finish()
}

/// The `compare` of a [`HandleClass`] for a `T: PartialOrd`.
///
/// # Safety
/// Both are `T`s held by handles.
pub unsafe extern "C" fn compare_of<T: PartialOrd>(a: *mut c_void, b: *mut c_void) -> i32 {
    match (*(a as *const T)).partial_cmp(&*(b as *const T)) {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Equal) => 0,
        Some(std::cmp::Ordering::Greater) => 1,
        None => 2,
    }
}

// --- Calls -------------------------------------------------------------------

thread_local! {
    static PANIC_MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Run an adapter's body: its result, owned, or the exception for Clorus
/// to throw: the `Error` it returned, or a panic's message. A panic never
/// unwinds into Clorus.
pub fn call(body: impl FnOnce() -> Result<Owned, Error>) -> RawValue {
    quiet_panics();
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(value)) => value.into_raw(),
        Ok(Err(error)) => error.into_exception(),
        Err(payload) => {
            let message = PANIC_MESSAGE
                .with(|m| m.borrow_mut().take())
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a Rust panic".to_string());
            Error::new(ErrorKind::Runtime, message).into_exception()
        }
    }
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
            let location = info.location().map(|l| format!(" (at {}:{})", l.file(), l.line())).unwrap_or_default();
            let kept = PANIC_MESSAGE.with(|m| {
                let mut m = m.borrow_mut();
                *m = Some(format!("panicked: {message}{location}"));
                true
            });
            if !kept {
                previous(info);
            }
        }));
    });
}

/// An argument, converted for the parameter it is passed to.
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn arg<'a, T: FromClorus<'a>>(raw: RawValue) -> Result<T, Error> {
    T::from_clorus(Value::from_raw(raw))
}

/// The `position`th argument (from 1) of a call to `callee`, converted for
/// the parameter it is passed to; an error names both.
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn arg_at<'a, T: FromClorus<'a>>(raw: RawValue, position: usize, callee: &str) -> Result<T, Error> {
    T::from_clorus(Value::from_raw(raw)).map_err(|error| match error {
        Error::New { kind, message } => Error::New { kind, message: format!("{callee}: argument {position}: {message}") },
        raised => raised,
    })
}

/// A handle's object, borrowed, for a parameter of type `&T`: what a Rust
/// function taking `&Uuid` is passed when called with a handle of a Uuid.
impl<'a, T: std::any::Any + Send + Sync> FromClorus<'a> for &'a T {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        handle_ref::<T>(value).ok_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))
    }
}

// --- Returning any value -------------------------------------------------------

/// How an adapter returns what a Rust call returned: converted when its type
/// has a Clojure meaning (`IntoClorus`), else as a handle whose class has the
/// type's `Display`, `Debug`, `PartialEq`, `Hash` and `PartialOrd` where it
/// implements them. The choice is made by `rustc` for the call's concrete
/// type (autoref dispatch: the more specific impl is found first), so it
/// needs no specialization.
#[macro_export]
macro_rules! returned {
    ($value:expr) => {{
        #[allow(unused_imports)]
        use $crate::dispatch::{
            CompareNo as _, CompareYes as _, DebugNo as _, DebugYes as _, DisplayNo as _, DisplayYes as _,
            EqNo as _, EqYes as _, HashNo as _, HashYes as _, OptionNo as _, OptionYes as _, ResultNo as _,
            ResultYes as _, ViaHandle as _, ViaInto as _,
        };
        let value = $value;
        // An `Err` is raised, as an exception saying its `Display`; `None`
        // is nil; what they hold is returned as any value is.
        let value = (&$crate::dispatch::Stage::new(value)).stage_result()?;
        let value = match (&$crate::dispatch::Stage::new(value)).stage_option() {
            Some(value) => value,
            None => return $crate::IntoClorus::into_clorus(()),
        };
        let probe = $crate::dispatch::Probe::of(&value);
        let parts = $crate::dispatch::ClassParts {
            display: (&probe).display_fn(),
            debug: (&probe).debug_fn(),
            eq: (&probe).eq_fn(),
            hash: (&probe).hash_fn(),
            compare: (&probe).compare_fn(),
        };
        (&$crate::dispatch::Ret::new(value)).into_clorus_value(parts)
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

    pub trait ResultYes {
        type Out;
        fn stage_result(&self) -> Result<Self::Out, Error>;
    }

    impl<T, E: std::fmt::Display> ResultYes for Stage<Result<T, E>> {
        type Out = T;
        fn stage_result(&self) -> Result<T, Error> {
            self.take().map_err(|e| Error::new(ErrorKind::Runtime, e.to_string()))
        }
    }

    pub trait ResultNo {
        type Out;
        fn stage_result(&self) -> Result<Self::Out, Error>;
    }

    impl<T> ResultNo for &Stage<T> {
        type Out = T;
        fn stage_result(&self) -> Result<T, Error> {
            Ok(self.take())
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

    /// What a handle's class says of its type beyond how to drop it.
    pub struct ClassParts {
        pub display: Option<TextFn>,
        pub debug: Option<TextFn>,
        pub eq: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool>,
        pub hash: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
        pub compare: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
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

    pub trait ViaInto {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    }

    impl<T: IntoClorus> ViaInto for Ret<T> {
        fn into_clorus_value(&self, _parts: ClassParts) -> Result<Owned, Error> {
            self.take().into_clorus()
        }
    }

    pub trait ViaHandle {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    }

    impl<T: Send + Sync + 'static> ViaHandle for &Ret<T> {
        fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
            Ok(unsafe { handle(self.take(), class_of::<T>(parts)) })
        }
    }

    /// The one class of `T` in this library, made on first use.
    pub fn class_of<T: 'static>(parts: ClassParts) -> &'static HandleClass {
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
            drop: drop_box::<T>,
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
