//! How an adapter returns what a Rust call returned: converted when its
//! type has a Clojure meaning, else as a handle.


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
///
/// `returned!(tuple: value)` returns a tuple as a vector of its items,
/// each returned as a value is (`mpsc::channel`'s sender and receiver):
/// for a call the bridge knows returns one, as the stage costs `rustc`
/// six conversions to check wherever it is.
#[macro_export]
macro_rules! returned {
    (@ $shape:ident, $value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{FutureLocal as _, FutureNo as _, FutureSend as _};
                match (&&&$crate::dispatch::Stage::new(value)).stage_future(|output| $crate::returned_now!(@ $shape, output)) {
                    Ok(value) => $crate::returned_now!(@ $shape, value),
                    Err(future) => Ok(future),
                }
            }
        }
    };
    (tuple: $value:expr) => {
        $crate::returned!(@ tuple, $value)
    };
    ($value:expr) => {
        $crate::returned!(@ plain, $value)
    };
}

/// How an adapter returns a value that borrows what its call was given or
/// called on, which no handle can hold past the call, used while the borrow
/// lasts:
/// - a future (an `async fn` method on `&self`: `TcpListener::accept`),
///   awaited during the call and returned as a Clorus future already done,
///   its output returned as [`returned!`] returns a value;
/// - a `Result` or an `Option` (`Result<(Vec<&str>, Rules), E>`), unwrapped
///   as [`returned!`] unwraps one, though Rust can iterate it, then:
/// - anything Rust can iterate (`slice::Iter<'_, f64>`, `str::Chars<'_>`),
///   returned as its items, as a list, each item returned as [`returned!`]
///   returns one: copied at the call, never read later;
/// - anything else (`&T` of a `Some`) as [`returned!`] returns a value.
///
/// The bridge uses it for a call whose value `rustc` says borrows. Which of
/// the two a value is, is the type's (autoref dispatch, as in
/// [`returned!`]): a future's lifetime cannot choose, as `rustc` chooses an
/// impl before it checks lifetimes, so a borrowing `Send` future would
/// otherwise be taken for one to spawn.
///
/// A tuple (a future's output, an item) is returned as a vector of its
/// items, as [`returned!`] returns one it is told is a tuple: these
/// adapters are few, and their items' types are not all ones the bridge
/// can name (a map's `(&K, &V)`).
#[macro_export]
macro_rules! returned_in_call {
    (@ $shape:ident, $value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{FutureLocal as _, FutureNo as _};
                // `&&`: a future's impl (on `&Stage`) is found before the
                // one for any value (on `Stage`).
                match (&&$crate::dispatch::Stage::new(value)).stage_future(|output| $crate::returned_now!(@ $shape, output)) {
                    Err(done) => Ok(done),
                    Ok(value) => {
                        #[allow(unused_imports)]
                        use $crate::dispatch::{
                            ItemsNo as _, ItemsYes as _, OptionNo as _, OptionYes as _, ResultNo as _, ResultYes as _,
                            TupleNo as _, TupleYes as _,
                        };
                        // A `Result` or `Option` is unwrapped as
                        // `returned!` unwraps one, though Rust can iterate
                        // it, and a tuple is a vector of its items.
                        let value = match (&$crate::dispatch::Stage::new(value)).stage_result() {
                            Ok(value) => value,
                            Err(error) => {
                                let message = $crate::error_message!(&error);
                                return Err($crate::Error::returned(message, $crate::value_of!(error)?));
                            }
                        };
                        let value = match (&$crate::dispatch::Stage::new(value)).stage_option() {
                            Some(value) => value,
                            None => return $crate::IntoClorus::into_clorus(()),
                        };
                        let value = $crate::tuple_stage!($shape, value);
                        let items = match (&$crate::dispatch::Stage::new(value)).stage_items() {
                            Ok(value) => return $crate::shown_or_value!(value),
                            Err(items) => items,
                        };
                        let mut list: ::std::vec::Vec<$crate::RawValue> = ::std::vec::Vec::new();
                        for item in items {
                            let item: ::std::result::Result<$crate::Owned, $crate::Error> = (move || $crate::returned_now!(@ $shape, item))();
                            match item {
                                Ok(item) => list.push(item.into_raw()),
                                Err(error) => {
                                    for raw in list {
                                        // SAFETY: each made above, owned here.
                                        drop(unsafe { $crate::Owned::from_raw(raw) });
                                    }
                                    return Err(error);
                                }
                            }
                        }
                        $crate::list_of(list)
                    }
                }
            }
        }
    };
    ($value:expr) => {
        $crate::returned_in_call!(@ tuple, $value)
    };
}

/// A chain of two method calls (`(.as-str (.find re text))`): the inner
/// call's `Err` raised and its `Option` unwrapped, as Clorus code does
/// with a call's value, nil raising what calling a method on nil raises;
/// then `$value`, its value, bound in the outer call. In code returning a
/// `Result` of an [`crate::Error`].
#[macro_export]
#[doc(hidden)]
macro_rules! chained {
    ($inner:expr, $name:expr, |$value:ident| $outer:expr) => {
        match $inner {
            inner => {
                #[allow(unused_imports)]
                use $crate::dispatch::{OptionNo as _, OptionYes as _, ResultNo as _, ResultYes as _};
                let inner = match (&$crate::dispatch::Stage::new(inner)).stage_result() {
                    Ok(value) => value,
                    Err(error) => {
                        let message = $crate::error_message!(&error);
                        return Err($crate::Error::returned(message, $crate::value_of!(error)?));
                    }
                };
                let $value = match (&$crate::dispatch::Stage::new(inner)).stage_option() {
                    Some(value) => value,
                    None => return Err($crate::Error::new($crate::ErrorKind::Nil, ::std::format!("can't call .{} on nil", $name))),
                };
                ::std::result::Result::<_, $crate::Error>::Ok($outer)
            }
        }
    };
}

/// A value used in its call that is neither a future nor items: data as
/// data, else one whose type shows (`Display`) as its text (chrono's
/// `DelayedFormat`, which borrows its format string, is the date it
/// formats), else as [`value_of!`] makes it.
#[macro_export]
#[doc(hidden)]
macro_rules! shown_or_value {
    ($value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{ShownData as _, ShownOther as _, ShownText as _};
                match (&&&$crate::dispatch::Stage::new(value)).stage_shown() {
                    Ok(shown) => shown,
                    Err(value) => $crate::value_of!(value),
                }
            }
        }
    };
}

/// A list of `items`, each owned and taken by the list: what
/// [`returned_in_call!`] returns.
pub fn list_of(items: Vec<crate::RawValue>) -> Result<crate::Owned, crate::Error> {
    // SAFETY: the runtime takes the items and makes a new list.
    crate::owned(unsafe { (crate::api().list)(items.as_ptr(), items.len()) })
}

/// What [`returned!`] does with a value that is not a future.
#[macro_export]
#[doc(hidden)]
macro_rules! returned_now {
    (@ $shape:ident, $value:expr) => {
        match $value {
            value => {
                #[allow(unused_imports)]
                use $crate::dispatch::{
                    CompareNo as _, CompareYes as _, DebugNo as _, DebugYes as _, DisplayNo as _,
                    DisplayYes as _, EqNo as _, EqYes as _, HashNo as _, HashYes as _, OptionNo as _,
                    OptionYes as _, OwnedNo as _, OwnedYes as _, ResultNo as _, ResultYes as _, StepNo as _,
                    StepYes as _, StreamNo as _, StreamYes as _, TupleNo as _, TupleYes as _, ViaBound as _,
                    ViaInto as _, ViaShared as _, ViaSharedSync as _,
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
                        let message = $crate::error_message!(&error);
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
                        let message = $crate::error_message!(&error);
                        return Err($crate::Error::returned(message, $crate::value_of!(error)?));
                    }
                };
                // A tuple, as a vector of its items, each a value.
                let value = $crate::tuple_stage!($shape, value);
                $crate::value_of!(value)
            }
        }
    };
    ($value:expr) => {
        $crate::returned_now!(@ plain, $value)
    };
}

/// [`returned_now!`]'s tuple stage: `tuple`, a tuple returned as a vector
/// of its items, each a value; `plain`, none, the value left as it is.
#[macro_export]
#[doc(hidden)]
macro_rules! tuple_stage {
    (plain, $value:ident) => {
        $value
    };
    // Each item as a value is returned (a stream a stream value, `None`
    // nil), as the bridge names an item's type (`returned_type!`).
    (tuple, $value:ident) => {
        match (&&$crate::dispatch::Stage::new($value)).stage_tuple(
            |item| (move || $crate::returned_now!(@ plain, item))(),
            |item| (move || $crate::returned_now!(@ plain, item))(),
            |item| (move || $crate::returned_now!(@ plain, item))(),
            |item| (move || $crate::returned_now!(@ plain, item))(),
            |item| (move || $crate::returned_now!(@ plain, item))(),
            |item| (move || $crate::returned_now!(@ plain, item))(),
        ) {
            Ok(value) => value,
            Err(vector) => return vector,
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
                    OwnedYes as _, ViaBound as _, ViaInto as _, ViaShared as _, ViaSharedSync as _,
                };
                let value = (&$crate::dispatch::Stage::new(value)).stage_owned();
                let probe = $crate::dispatch::Probe::of(&value);
                let parts = $crate::dispatch::ClassParts {
                    display: (&probe).display_fn(),
                    debug: (&probe).debug_fn(),
                    eq: (&probe).eq_fn(),
                    hash: (&probe).hash_fn(),
                    compare: (&probe).compare_fn(),
                };
                (&&&$crate::dispatch::Ret::new(value)).into_clorus_value(parts)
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
                    HashYes as _, ProbeAs as _, ProbeLent as _, ViaBound as _,
                    ViaInto as _, ViaLent as _, ViaShared as _, ViaSharedSync as _,
                };
                let value = (&&&$crate::dispatch::Stage::new(value)).stage_arg();
                let probe = (&value).probe();
                let parts = $crate::dispatch::ClassParts {
                    display: (&probe).display_fn(),
                    debug: (&probe).debug_fn(),
                    eq: (&probe).eq_fn(),
                    hash: (&probe).hash_fn(),
                    compare: (&probe).compare_fn(),
                };
                (&&&$crate::dispatch::Ret::new(value)).into_clorus_value(parts)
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
        use $crate::dispatch::{ViaBound as _, ViaInto as _, ViaShared as _, ViaSharedSync as _};
        (&&&$crate::dispatch::Ret::new($crate::returned_type!($value))).witness()
    }};
}

/// What a method adapter calls a method on, given a reference to the value
/// it was called on: the value, or for a stream value a view of it with its
/// own methods (`next`, `close`) and, through it, its stream's (`recv`):
/// a Rust value keeps its methods however it reached Clorus.
#[macro_export]
#[doc(hidden)]
macro_rules! receiver {
    ($receiver:expr) => {{
        #[allow(unused_imports)]
        use $crate::dispatch::{ReceiverAny as _, ReceiverStream as _};
        (&&$crate::dispatch::Stage::new($receiver)).receiver()
    }};
}

/// What an error says, for the exception raised for it: its `Display`,
/// else its `Debug`, else its type's name. Every `Result` a call returns is
/// unwrapped, whatever its error (`Vec<pest::error::Error<R>>`).
#[macro_export]
#[doc(hidden)]
macro_rules! error_message {
    ($error:expr) => {{
        #[allow(unused_imports)]
        use $crate::dispatch::{DescribeDebug as _, DescribeDisplay as _, DescribeName as _};
        (&&&$crate::dispatch::Describe($error)).describe()
    }};
}
