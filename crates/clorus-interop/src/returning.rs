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

/// How an adapter returns a value that borrows what its call was given or
/// called on (`slice::Iter<'_, f64>`, `str::Chars<'_>`), which no handle can
/// hold past the call: its items, walked while the borrow lasts, as a list,
/// each item returned as [`returned!`] returns a value. The bridge uses it
/// for a call whose value `rustc` says borrows, when the value is one Rust
/// can iterate (`IntoIterator`); the items are copied at the call, never
/// read later.
#[macro_export]
macro_rules! returned_items {
    ($value:expr) => {
        match $value {
            value => {
                let mut items: ::std::vec::Vec<$crate::RawValue> = ::std::vec::Vec::new();
                for item in value {
                    let item: ::std::result::Result<$crate::Owned, $crate::Error> = (move || $crate::returned_now!(item))();
                    match item {
                        Ok(item) => items.push(item.into_raw()),
                        Err(error) => {
                            for raw in items {
                                // SAFETY: each made above, owned here.
                                drop(unsafe { $crate::Owned::from_raw(raw) });
                            }
                            return Err(error);
                        }
                    }
                }
                $crate::list_of(items)
            }
        }
    };
}

/// A list of `items`, each owned and taken by the list: what
/// [`returned_items!`] returns.
pub fn list_of(items: Vec<crate::RawValue>) -> Result<crate::Owned, crate::Error> {
    // SAFETY: the runtime takes the items and makes a new list.
    crate::owned(unsafe { (crate::api().list)(items.as_ptr(), items.len()) })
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
