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

#[macro_use]
mod api;
pub use api::*;

#[macro_use]
mod value;
pub use value::*;

#[macro_use]
mod numbers;

#[macro_use]
mod text;
pub use text::*;

#[macro_use]
mod optional;

#[macro_use]
mod collections;
pub use collections::ArrayItem;

// Buffers lent to a Rust call's slice parameters.
mod lending;

#[macro_use]
mod handles;
pub use handles::*;

// Drops of values that are not Send, run on their own thread.
mod owner_drops;

/// Clojure's functions on Rust values, as methods of every type that has
/// what each needs: the bridge settles them on each type the program's
/// values can have, as it settles the methods the program calls, so `(+ a
/// b)` on two `Vec3`s calls `Vec3`'s `Add` and returns what it returns.
/// (`count` and `get` are the types' own `len` and `get`.)
pub mod clojure;

#[macro_use]
mod typing;
pub use typing::*;

#[macro_use]
mod panics;
pub use panics::*;

#[macro_use]
mod closures;
pub use closures::*;

#[macro_use]
mod args;
pub use args::*;

#[macro_use]
mod futures;
pub use futures::*;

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
pub mod streams;

#[macro_use]
mod returning;
pub use returning::list_of;

/// What [`returned!`] expands to use. Each capability has two traits with
/// one method name: `…Yes`, implemented on `Probe<T>` when `T` has the
/// trait, and `…No`, on `&Probe<T>` for any `T`. Called on `&Probe<T>`,
/// the method resolves to `…Yes` when it applies, as it needs no autoref.
pub mod dispatch;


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

    /// Implemented twice for a `Send` type, so `<T as NotSend<_>>::check()`
    /// compiles only for a type that is not `Send`; `NotSync` likewise.
    trait NotSend<A> {
        fn check() {}
    }
    impl<T: ?Sized> NotSend<()> for T {}
    impl<T: ?Sized + Send> NotSend<u8> for T {}
    trait NotSync<A> {
        fn check() {}
    }
    impl<T: ?Sized> NotSync<()> for T {}
    impl<T: ?Sized + Sync> NotSync<u8> for T {}

    #[test]
    fn a_borrow_stays_on_the_thread_that_took_it() {
        // Its drop releases the borrow of the thread it runs on, and what
        // it reaches may be reachable only there (an Rc).
        <handles::SlotRef<'static, i64> as NotSend<_>>::check();
        <handles::SlotRef<'static, i64> as NotSync<_>>::check();
        <handles::SlotMut<'static, i64> as NotSend<_>>::check();
        <handles::SlotMut<'static, i64> as NotSync<_>>::check();
        <handles::SlotRef<'static, std::rc::Rc<()>> as NotSend<_>>::check();
        <handles::SlotMut<'static, std::rc::Rc<()>> as NotSend<_>>::check();
    }

    #[test]
    fn threads_reading_at_once_each_release_their_own_borrow() {
        let slot = Slot::shared_sync(5i64);
        let (both_reading, wait) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
        std::thread::scope(|threads| {
            for _ in 0..2 {
                threads.spawn(|| {
                    let read = slot.read().unwrap();
                    both_reading.wait();
                    assert_eq!(*read, 5);
                    drop(read);
                    wait.wait();
                });
            }
        });
        // Every borrow released: the write is not left waiting.
        *slot.write().unwrap() += 1;
        assert_eq!(*slot.read().unwrap(), 6);
    }

    #[test]
    fn a_lent_value_is_reached_while_its_call_runs_and_gone_after() {
        let mut n = 41_i64;
        let lease = Lease::open();
        let slot = unsafe { Slot::lent(&mut n as *mut i64, true) };
        *slot.write().unwrap() += 1;
        assert_eq!(*slot.read().unwrap(), 42);
        assert!(refused(slot.take(Taker::Returned)).contains("cannot take it by value"));
        drop(lease);
        assert!(refused(slot.read()).contains("by a call that has returned"));
        assert_eq!(n, 42);
    }

    /// A value taken by value is gone from its handle, and using the
    /// handle again names what took it, as Rust's "value moved here" does.
    #[test]
    fn a_taken_value_names_what_took_it() {
        let cases = [
            (Taker::Argument { callee: "geo::path_of", position: 1 }, "taken by geo::path_of, which takes its argument 1 by value: this handle holds nothing now"),
            (Taker::Receiver { method: "PathBuilder.build" }, "taken by PathBuilder.build, which takes self by value: this handle holds nothing now"),
            (Taker::Returned, "taken by Rust, as a value Clorus code returned to it: this handle holds nothing now"),
        ];
        for (taker, says) in cases {
            let slot = Slot::shared_sync(String::from("held"));
            assert_eq!(slot.take(taker).unwrap(), "held");
            for message in [refused(slot.read()), refused(slot.write()), refused(slot.take(Taker::Returned))] {
                assert!(message.starts_with("the alloc::string::String was "), "{message}");
                assert!(message.contains(says), "{message}");
            }
        }
    }

    #[test]
    fn a_value_lent_by_shared_reference_cannot_be_changed() {
        let n = 7_i64;
        let _lease = Lease::open();
        let slot = unsafe { Slot::lent(&n as *const i64 as *mut i64, false) };
        assert_eq!(*slot.read().unwrap(), 7);
        assert!(refused(slot.write()).contains("lent as &"));
    }

    #[test]
    fn leases_nest_and_one_lent_outside_any_is_gone_at_once() {
        let (mut a, mut b) = (1_i64, 2_i64);
        let outer = Lease::open();
        let first = unsafe { Slot::lent(&mut a as *mut i64, true) };
        let inner = Lease::open();
        let second = unsafe { Slot::lent(&mut b as *mut i64, true) };
        drop(inner);
        assert!(refused(second.read()).contains("returned"));
        assert_eq!(*first.read().unwrap(), 1);
        drop(outer);
        assert!(refused(first.read()).contains("returned"));
        let mut c = 3_i64;
        assert!(refused(unsafe { Slot::lent(&mut c as *mut i64, true) }.read()).contains("returned"));
    }
}
