//! What adapters use to name a value's type for `rustc` without naming it:
//! slots a lent value's type is read from, and types of expressions.

use crate::*;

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

/// An argument a closure is passed, whose type is recorded (see
/// [`record_type!`]). Which way, its type alone settles.
pub struct Recording<A>(pub A);

/// Recording a reference's type: the type it refers to, as
/// [`lend_type`] records it.
pub trait RecordLent<T> {
    fn record(&self, slot: LentSlot<T>);
}

impl<A: LentArg> RecordLent<A::Of> for &&Recording<A> {
    fn record(&self, _slot: LentSlot<A::Of>) {}
}

/// Recording a value's type: a value a closure is given, not lent (gpui's
/// `hover` gives its closure a `StyleRefinement`).
pub trait RecordGiven<T> {
    fn record(&self, slot: LentSlot<T>);
}

impl<T> RecordGiven<T> for &Recording<T> {
    fn record(&self, _slot: LentSlot<T>) {}
}

/// Record in `$slot` the type of `$arg`, a closure's argument: the type a
/// reference refers to, or a value's own. Which, its type settles, so one
/// expression records either (see [`lent_type`]).
#[macro_export]
macro_rules! record_type {
    ($slot:expr, $arg:expr) => {{
        #[allow(unused_imports)]
        use $crate::{RecordGiven as _, RecordLent as _};
        (&&&$crate::Recording($arg)).record($slot)
    }};
}

/// Make `a` and `b` of one type, for code that is type-checked and never
/// run.
pub fn same_type<T>(_a: &T, _b: &T) {}

/// The type a closure's reference argument refers to, as [`lend_type`]
/// recorded it: for code that is type-checked and never run.
pub fn lent_type<T>(_slot: LentSlot<T>) -> T {
    unreachable!("names a type; never called")
}

/// What `future` gives when done, for code that is type-checked and never
/// run: the value a future that borrows is awaited for during its call
/// (`TcpListener::accept`'s), which borrows nothing when its output does
/// not.
pub fn output_of<F: std::future::Future>(_future: F) -> F::Output {
    unreachable!("names a type; never called")
}

/// An item of `items`, for code that is type-checked and never run: what a
/// value that borrows is walked as during its call gives (`find_iter`'s
/// `Match`), which borrows nothing when its type does not.
pub fn item_of<I: IntoIterator>(_items: I) -> I::Item {
    unreachable!("names a type; never called")
}

/// What `value` derefs to, for code that is type-checked and never run: the
/// type a value Rust lends Clorus code may be passed as (see
/// [`lent_deref`]), whose name `rustc` gives.
pub fn deref_of<T: std::ops::DerefMut>(_value: T) -> T::Target
where
    T::Target: Sized,
{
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
