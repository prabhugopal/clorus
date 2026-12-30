//! Clorus values as Rust sees them: owned and borrowed, their kinds, the
//! errors converting them raises, and the two conversion traits.

use crate::*;

/// An owned Clorus value: released when dropped.
#[derive(Debug)]
pub struct Owned(RawValue);

// SAFETY: a Clorus value may be used and released from any thread, as
// Clojure's are: its count is atomic, and what is mutable in it (an atom,
// a volatile, an array) is as safe to share as Clojure's. A Rust value it
// holds as a handle is reached only on a thread its class allows (a value
// not `Send` on its own, see `Lease`), and dropped there (`owner_drops`).
// So a Rust closure may return one where its result must be `Send`
// (`smol::unblock`'s), as `Function` and `Reified` hold one.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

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
    pub(crate) raw: RawValue,
    pub(crate) _owner: PhantomData<&'a ()>,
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
            let context = unsafe { &mut *(context as *mut Context) };
            match (context.f)(unsafe { Value::from_raw(item) }) {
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
            let context = unsafe { &mut *(context as *mut Context) };
            match (context.f)(unsafe { Value::from_raw(key) }, unsafe { Value::from_raw(value) }) {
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
    /// An `Err` a Rust call returned: an exception saying what the error
    /// says (its `Display`, else its `Debug`), whose data holds the error as a Clorus value, under `:rust/error`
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

    /// An item of a byte array, a Java (signed) byte: the long it is, as
    /// Clojure reads one (`(seq (byte-array [-1]))` is `(-1)`). `u8`
    /// keeps its bits instead (`-1` is `255`), as Rust's bytes are.
    fn from_byte(byte: i8) -> Result<Self, Error> {
        // SAFETY: a new long, owned by `long` for the conversion.
        let long = unsafe { Owned::from_raw((api().long)(byte as i64)) };
        Self::from_clorus(unsafe { Value::from_raw(long.borrow().raw()) })
    }

    /// When `Self` is laid out as a primitive array's elements are (an
    /// `f32` as a `float-array`'s): which, so a slice of `Self` takes such
    /// an array's elements as they are, in one copy, rather than each one
    /// converted. Only this crate's numbers name one: an `ArrayLayout` is
    /// made nowhere else.
    #[doc(hidden)]
    fn array_layout() -> Option<crate::collections::ArrayLayout> {
        None
    }
}

/// A Clorus value from a Rust value, as a function returning `Self` gives
/// it back.
pub trait IntoClorus {
    fn into_clorus(self) -> Result<Owned, Error>;
}

pub(crate) fn owned(raw: RawValue) -> Result<Owned, Error> {
    Ok(unsafe { Owned::from_raw(raw) })
}
