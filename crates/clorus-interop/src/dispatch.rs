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

/// What a method is called on: the value itself ([`ReceiverAny`]), or for
/// a stream value its stream ([`ReceiverStream`]), so a stream keeps the
/// methods of the Rust value it is (`recv` of a channel's receiver). See
/// [`crate::receiver!`].
pub trait ReceiverAny {
    type Out;
    fn receiver(&self) -> Self::Out;
}

// On `Stage`, found after `ReceiverStream`'s impls on `&Stage` (both
// called on `&&Stage`).
impl<T> ReceiverAny for Stage<T> {
    type Out = T;
    fn receiver(&self) -> T {
        self.take()
    }
}

/// A stream value's methods: its own (`next`, `close`), then its stream's.
pub trait ReceiverStream {
    type Out;
    fn receiver(&self) -> Self::Out;
}

#[cfg(feature = "streams")]
impl<'a, S> ReceiverStream for &Stage<&'a crate::streams::Streamed<S>> {
    type Out = crate::streams::StreamMethods<'a, S>;
    fn receiver(&self) -> Self::Out {
        crate::streams::StreamMethods::new(self.take())
    }
}

#[cfg(feature = "streams")]
impl<'a, S> ReceiverStream for &Stage<&'a mut crate::streams::Streamed<S>> {
    type Out = crate::streams::StreamMethods<'a, S>;
    fn receiver(&self) -> Self::Out {
        crate::streams::StreamMethods::new(self.take())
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

/// A tuple, as Clojure code holds a pair: a vector of its items, each
/// converted by its own function (`returned_now!` passes `value_of!` for
/// each), so a tuple of Rust values (`mpsc::channel`'s `(Sender,
/// Receiver)`) is a vector of handles, destructured as `[tx rx]`. The
/// functions past a tuple's length take [`NotATuple`], never called.
pub trait TupleYes {
    type Out;
    type I0;
    type I1;
    type I2;
    type I3;
    type I4;
    type I5;
    #[allow(clippy::too_many_arguments)]
    fn stage_tuple(
        &self,
        c0: Convert<Self::I0>,
        c1: Convert<Self::I1>,
        c2: Convert<Self::I2>,
        c3: Convert<Self::I3>,
        c4: Convert<Self::I4>,
        c5: Convert<Self::I5>,
    ) -> Result<Self::Out, Result<Owned, Error>>;
}

/// A vector of `items`, each converted, or the first error.
fn vector_of(items: Vec<Result<Owned, Error>>) -> Result<Owned, Error> {
    let items: Vec<Owned> = items.into_iter().collect::<Result<_, _>>()?;
    let raws: Vec<RawValue> = items.into_iter().map(Owned::into_raw).collect();
    // SAFETY: the runtime takes the items and makes a new vector, owned.
    Ok(unsafe { Owned::from_raw((api().vector)(raws.as_ptr(), raws.len())) })
}

/// One `TupleYes` impl, for tuples of the `items` named: `params` names
/// all six functions, `types` their item types (`NotATuple` past the end).
macro_rules! tuple_stage {
    ([$($name:ident),+] [$($index:tt $item:ident),+] [$p0:ident $p1:ident $p2:ident $p3:ident $p4:ident $p5:ident] [$t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $t5:ty]) => {
        impl<$($name),+> TupleYes for &Stage<($($name,)+)> {
            type Out = NotATuple;
            type I0 = $t0;
            type I1 = $t1;
            type I2 = $t2;
            type I3 = $t3;
            type I4 = $t4;
            type I5 = $t5;
            fn stage_tuple(
                &self,
                $p0: Convert<$t0>,
                $p1: Convert<$t1>,
                $p2: Convert<$t2>,
                $p3: Convert<$t3>,
                $p4: Convert<$t4>,
                $p5: Convert<$t5>,
            ) -> Result<NotATuple, Result<Owned, Error>> {
                let _ = ($p0, $p1, $p2, $p3, $p4, $p5);
                let tuple = self.take();
                Err(vector_of(vec![$($item(tuple.$index)),+]))
            }
        }
    };
}

type N = NotATuple;
tuple_stage!([A] [0 c0] [c0 c1 c2 c3 c4 c5] [A, N, N, N, N, N]);
tuple_stage!([A, B] [0 c0, 1 c1] [c0 c1 c2 c3 c4 c5] [A, B, N, N, N, N]);
tuple_stage!([A, B, C] [0 c0, 1 c1, 2 c2] [c0 c1 c2 c3 c4 c5] [A, B, C, N, N, N]);
tuple_stage!([A, B, C, D] [0 c0, 1 c1, 2 c2, 3 c3] [c0 c1 c2 c3 c4 c5] [A, B, C, D, N, N]);
tuple_stage!([A, B, C, D, E] [0 c0, 1 c1, 2 c2, 3 c3, 4 c4] [c0 c1 c2 c3 c4 c5] [A, B, C, D, E, N]);
tuple_stage!([A, B, C, D, E, F] [0 c0, 1 c1, 2 c2, 3 c3, 4 c4, 5 c5] [c0 c1 c2 c3 c4 c5] [A, B, C, D, E, F]);

/// What is not a tuple, passed on.
pub trait TupleNo {
    type Out;
    type I0;
    type I1;
    type I2;
    type I3;
    type I4;
    type I5;
    #[allow(clippy::too_many_arguments)]
    fn stage_tuple(
        &self,
        c0: Convert<Self::I0>,
        c1: Convert<Self::I1>,
        c2: Convert<Self::I2>,
        c3: Convert<Self::I3>,
        c4: Convert<Self::I4>,
        c5: Convert<Self::I5>,
    ) -> Result<Self::Out, Result<Owned, Error>>;
}

impl<T> TupleNo for Stage<T> {
    type Out = T;
    type I0 = N;
    type I1 = N;
    type I2 = N;
    type I3 = N;
    type I4 = N;
    type I5 = N;
    fn stage_tuple(&self, _: Convert<N>, _: Convert<N>, _: Convert<N>, _: Convert<N>, _: Convert<N>, _: Convert<N>) -> Result<T, Result<Owned, Error>> {
        Ok(self.take())
    }
}

/// The value a tuple stage passes on when it took the tuple: none is.
pub enum NotATuple {}

impl IntoClorus for NotATuple {
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {}
    }
}

/// The value a future stage passes on when it took the future: none is.
pub enum NotAFuture {}

impl IntoClorus for NotAFuture {
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {}
    }
}

/// None to walk: what [`returned_in_call!`] walks when the value was a
/// future, awaited instead.
impl IntoIterator for NotAFuture {
    type Item = NotAFuture;
    type IntoIter = std::iter::Empty<NotAFuture>;
    fn into_iter(self) -> Self::IntoIter {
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

/// A `Result`, whatever its error: its `Err` is returned as a value of its
/// own, for the exception to hold, and said as [`crate::error_message!`]
/// says it.
pub trait ResultYes {
    type Out;
    type Err;
    fn stage_result(&self) -> Result<Self::Out, Self::Err>;
}

impl<T, E> ResultYes for Stage<Result<T, E>> {
    type Out = T;
    type Err = E;
    fn stage_result(&self) -> Result<T, E> {
        self.take()
    }
}

pub trait ResultNo {
    type Out;
    type Err;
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

/// What an error says, for the exception raised for it: its `Display`
/// ([`DescribeDisplay`]), else its `Debug` ([`DescribeDebug`]), else its
/// type's name ([`DescribeName`]). See [`crate::error_message!`].
pub struct Describe<'a, T>(pub &'a T);

pub trait DescribeDisplay {
    fn describe(&self) -> String;
}

impl<T: std::fmt::Display> DescribeDisplay for &&Describe<'_, T> {
    fn describe(&self) -> String {
        self.0.to_string()
    }
}

pub trait DescribeDebug {
    fn describe(&self) -> String;
}

impl<T: std::fmt::Debug> DescribeDebug for &Describe<'_, T> {
    fn describe(&self) -> String {
        format!("{:?}", self.0)
    }
}

pub trait DescribeName {
    fn describe(&self) -> String;
}

impl<T> DescribeName for Describe<'_, T> {
    fn describe(&self) -> String {
        format!("an error of type {}", std::any::type_name::<T>())
    }
}

/// A value that borrows, returned by [`crate::returned_in_call!`]: what Rust
/// can iterate as its items ([`ItemsYes`]), anything else as a value
/// ([`ItemsNo`]). Each gives the other arm a type that is never made.
/// A value used in its call: data, kept for [`crate::value_of!`]
/// ([`ShownData`]); else its text, of a type that shows ([`ShownText`]);
/// else kept ([`ShownOther`]). See [`crate::shown_or_value!`].
pub trait ShownData {
    type Kept;
    fn stage_shown(&self) -> Result<Result<Owned, Error>, Self::Kept>;
}

impl<T: IntoClorus> ShownData for &&Stage<T> {
    type Kept = T;
    fn stage_shown(&self) -> Result<Result<Owned, Error>, T> {
        Err(self.take())
    }
}

pub trait ShownText {
    type Kept;
    fn stage_shown(&self) -> Result<Result<Owned, Error>, Self::Kept>;
}

// `Kept` is never made: `()`, which `value_of!` takes, as `!` it does not.
impl<T: std::fmt::Display> ShownText for &Stage<T> {
    type Kept = ();
    fn stage_shown(&self) -> Result<Result<Owned, Error>, ()> {
        Ok(self.take().to_string().into_clorus())
    }
}

pub trait ShownOther {
    type Kept;
    fn stage_shown(&self) -> Result<Result<Owned, Error>, Self::Kept>;
}

impl<T> ShownOther for Stage<T> {
    type Kept = T;
    fn stage_shown(&self) -> Result<Result<Owned, Error>, T> {
        Err(self.take())
    }
}

pub trait ItemsYes {
    type Value;
    type Items: Iterator;
    fn stage_items(&self) -> Result<Self::Value, Self::Items>;
}

impl<I: IntoIterator> ItemsYes for Stage<I> {
    type Value = ();
    type Items = I::IntoIter;
    fn stage_items(&self) -> Result<(), I::IntoIter> {
        Err(self.take().into_iter())
    }
}

pub trait ItemsNo {
    type Value;
    type Items: Iterator;
    fn stage_items(&self) -> Result<Self::Value, Self::Items>;
}

impl<T> ItemsNo for &Stage<T> {
    type Value = T;
    type Items = std::iter::Empty<()>;
    fn stage_items(&self) -> Result<T, std::iter::Empty<()>> {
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
