//! Clorus functions as Rust closures and trait objects, reifies as trait
//! implementations, and what a callback returns.

use crate::*;

/// A Clorus function passed to Rust: what a closure calls. Clojure's
/// functions, and what it calls as one (a keyword, a map...).
#[derive(Clone)]
pub struct Function {
    pub(crate) value: Owned,
    /// The call it was passed to, and as which argument: what its errors
    /// name.
    pub(crate) callee: &'static str,
    pub(crate) position: usize,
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
    pub(crate) fn converted<R: FromCallback>(&self, result: Owned) -> R {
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
/// a future whose first poll runs the Clorus function on the runtime's
/// cached pool (see [`run_detached`]), never the executor's, so a slow function, or one waiting on other
/// async calls, does not hold up the executor's threads. A Clorus future
/// the function returns is waited for there too: Rust gets its value.
/// What the function throws comes out of the future, unwinding to the
/// Clorus code that called into Rust. Dropped before it is done, the
/// future leaves the function to run to its end, as Clojure's future does.
pub struct CallbackFuture<R> {
    pub(crate) call: Option<(Function, Vec<Owned>)>,
    pub(crate) state: std::sync::Arc<CallbackState<R>>,
}

pub(crate) struct CallbackState<R> {
    pub(crate) outcome: std::sync::Mutex<Option<std::thread::Result<R>>>,
    pub(crate) waker: std::sync::Mutex<Option<std::task::Waker>>,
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
            // On the cached pool, as a Clojure future runs.
            run_detached(move || {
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
            });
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
    pub(crate) value: Owned,
    /// The trait, as the program's protocol names it (`geo::Shape`).
    pub(crate) protocol: &'static str,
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
pub(crate) fn seqable(value: Value<'_>) -> bool {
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

    pub(crate) fn value(&self) -> Owned {
        self.0.take().expect("a wanted value is taken once")
    }

    /// A value of the type wanted, for code type-checked and never run:
    /// what ties `T` to the type a closure returns (see [`called!`]).
    pub fn never(&self) -> T {
        unreachable!("names a type; never called")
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

/// What a closure's body gives where Rust's bound wants a future: nothing
/// of the future's type, so a closure built so does not compile and one
/// returning a future is built instead (see `callback_future`). A Clorus
/// function's value is no Rust future: code awaiting Rust gives a Clorus
/// future, which `callback_future` awaits.
pub enum NotAFuture {}

/// A [`Want`] of a future (see [`NotAFuture`]): refused, where [`called!`]
/// makes a closure's value.
pub trait WantFuture<T> {
    fn want(&self) -> Result<NotAFuture, Error>;
}

impl<T: std::future::Future> WantFuture<T> for &&&Want<T> {
    fn want(&self) -> Result<NotAFuture, Error> {
        unreachable!("a closure wanting a future does not compile")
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
            Some(slot) => slot.take(Taker::Returned),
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
/// back its value as the closure returns it, the type Rust's bound fixes:
/// one Clorus converts to, or a Rust value of it a handle holds, copied
/// when it can be, else taken (see [`Want`]), as gpui's `hover` takes a
/// closure given a `StyleRefinement` and returning one. Not a future: such
/// a closure does not compile (see [`NotAFuture`]).
#[macro_export]
macro_rules! called {
    ($f:expr $(, $arg:expr)* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::{WantConverted as _, WantCopied as _, WantFuture as _, WantTaken as _};
        let _lease = $crate::Lease::open();
        let function = &$f;
        let want = $crate::Want::new(function.value_of(&[$($crate::callback_arg($crate::arg_of!($arg))),*]));
        // What the closure returns is what is wanted: known here, from
        // its bound, so the way of making it is chosen below.
        #[allow(unreachable_code)]
        if false {
            return want.never();
        }
        function.taken((&&&&want).want())
    }};
}

/// Keep a panic's message for [`call`] to raise, instead of printing it:
/// Clorus reports it when the exception goes uncaught.
pub(crate) fn quiet_panics() {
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
