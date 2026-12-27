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

// Called on `&&&Ret<T>`: `ViaInto` and `ViaLent` (on `&&Ret`) apply
// first, then `ViaSharedSync` (on `&&&Ret`, for a `Send + Sync` type),
// then `ViaShared` (on `&Ret`, for a `Send` one), then `ViaBound` (on
// `Ret`). That a type is `Sync`, so threads may borrow it `&` at once, is
// this choice's: what `rustc` proves, no flag a caller sets.

/// A value [`returned!`] converts to Clorus data.
pub struct Converted;
/// A value [`returned!`] holds as a handle of `T`.
pub struct Handle<T>(PhantomData<T>);

pub trait ViaInto {
    // `&self`, not `self`: these traits pick an impl by autoref, which only
    // works on a borrowed receiver. The value is still taken (`Ret::take`).
    #[allow(clippy::wrong_self_convention)]
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    fn witness(&self) -> Converted;
}

impl<T: IntoClorus> ViaInto for &&Ret<T> {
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
    // `&self`, not `self`: these traits pick an impl by autoref, which only
    // works on a borrowed receiver. The value is still taken (`Ret::take`).
    #[allow(clippy::wrong_self_convention)]
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    fn witness(&self) -> Handle<Self::Of>;
    type Of;
}

impl<T> ViaLent for &&Ret<Lent<T>> {
    type Of = T;
    fn witness(&self) -> Handle<T> {
        Handle(PhantomData)
    }
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
        let lent = self.take();
        // SAFETY: a `Lent` is made of a reference for the call running on
        // this thread, which its lease outlives no further (see `Lent`).
        Ok(unsafe { handle(Slot::lent(lent.value, lent.mutable), class_of::<T>(parts)) })
    }
}

/// A handle any thread may use, and threads may borrow `&` at once: the
/// type is `Send` and `Sync`.
pub trait ViaSharedSync {
    // `&self`, not `self`: these traits pick an impl by autoref, which only
    // works on a borrowed receiver. The value is still taken (`Ret::take`).
    #[allow(clippy::wrong_self_convention)]
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    fn witness(&self) -> Handle<Self::Of>;
    type Of;
}

impl<T: Send + Sync + 'static> ViaSharedSync for &&&Ret<T> {
    type Of = T;
    fn witness(&self) -> Handle<T> {
        Handle(PhantomData)
    }
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
        Ok(unsafe { handle(Slot::shared_sync(self.take()), class_of::<T>(parts)) })
    }
}

/// A handle any thread may use, one at a time: the type is `Send`, not
/// `Sync`.
pub trait ViaShared {
    // `&self`, not `self`: these traits pick an impl by autoref, which only
    // works on a borrowed receiver. The value is still taken (`Ret::take`).
    #[allow(clippy::wrong_self_convention)]
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error>;
    fn witness(&self) -> Handle<Self::Of>;
    type Of;
}

impl<T: Send + 'static> ViaShared for &Ret<T> {
    type Of = T;
    fn witness(&self) -> Handle<T> {
        Handle(PhantomData)
    }
    fn into_clorus_value(&self, parts: ClassParts) -> Result<Owned, Error> {
        Ok(unsafe { handle(Slot::shared(self.take()), class_of::<T>(parts)) })
    }
}

/// A handle that stays on this thread: the type is not `Send`.
pub trait ViaBound {
    // `&self`, not `self`: these traits pick an impl by autoref, which only
    // works on a borrowed receiver. The value is still taken (`Ret::take`).
    #[allow(clippy::wrong_self_convention)]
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
