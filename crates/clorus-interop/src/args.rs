//! An adapter's arguments: converted, copied, taken, or lent as `&` and
//! `&mut` for the length of a call.

use crate::*;
use crate::collections::array_data;

/// An argument of a call, as an adapter converts it for its parameter.
/// Made in the call's expression, it lives until the call has returned and
/// its result has been converted, and holds what its conversion borrowed:
/// a handle's value locked for a `&T` or `&mut T` parameter, or a `Vec` a
/// `&[T]` parameter points into.
pub struct Arg {
    pub(crate) raw: RawValue,
    pub(crate) position: usize,
    pub(crate) callee: &'static str,
    /// What conversions keep alive, their lifetimes erased: each borrows
    /// the argument's value, which the caller keeps alive for the call.
    pub(crate) held: RefCell<Vec<Kept>>,
}

/// Anything an [`Arg`] holds.
pub trait Held {}
impl<T: ?Sized> Held for T {}

/// A value an [`Arg`] holds for the call, owned through the raw pointer it
/// was boxed into: what it lends is reached through that pointer only, so
/// no `Box` is moved or retagged while a loan of it lives.
pub(crate) struct Kept(*mut (dyn Held + 'static));

impl Drop for Kept {
    fn drop(&mut self) {
        // SAFETY: made by `Box::into_raw` in `Arg::keep`, dropped once.
        drop(unsafe { Box::from_raw(self.0) });
    }
}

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

    /// Keep `held` until the call is over: where it lives, which never
    /// moves and is reached through this pointer only.
    fn keep<'b, H: 'b>(&'b self, held: H) -> *mut H {
        let raw: *mut H = Box::into_raw(Box::new(held));
        let erased: *mut (dyn Held + 'b) = raw;
        // SAFETY: what is held borrows only the argument's value, live for
        // the call; it is dropped with `self`, after every use of what it
        // lends, which `'b` (a borrow of `self`) bounds.
        let erased: *mut (dyn Held + 'static) = unsafe { std::mem::transmute(erased) };
        self.held.borrow_mut().push(Kept(erased));
        raw
    }

    /// Keep `held` until the call is over; `lent` is what it lends.
    pub(crate) fn hold<'b, H: 'b, R: ?Sized>(&'b self, held: H, lent: impl FnOnce(&H) -> &R) -> &'b R {
        let raw = self.keep(held);
        // SAFETY: `raw` lives until `self` drops (see `keep`).
        lent(unsafe { &*raw })
    }

    /// Like [`Arg::hold`], lending mutably. A `&mut` from `&self`, as an
    /// arena's allocation is: each call keeps a value of its own, which
    /// only the loan returned reaches, so no two loans alias.
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn hold_mut<'b, H: 'b, R: ?Sized>(&'b self, held: H, lent: impl FnOnce(&mut H) -> &mut R) -> &'b mut R {
        let raw = self.keep(held);
        // SAFETY: as in `hold`; this call's value, lent once.
        lent(unsafe { &mut *raw })
    }

    pub(crate) fn named(&self, error: Error) -> Error {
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

/// A `&[T]` parameter: the items, collected for the call. Given a
/// primitive array of `T`s (an `&[f32]` a `float-array`), its elements as
/// they are, each read once rather than converted: a copy, so nothing
/// Clorus does to the array during the call (a callback's `aset`) changes
/// what Rust was lent.
impl<'b, T: FromClorus<'b> + 'b> FromArg<'b> for &'b [T] {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        if let Some(layout) = T::array_layout() {
            // A buffer of `T`s: its own elements, borrowed shared.
            if let Some(info) = crate::lending::buffer_of(arg.raw, layout.0) {
                crate::lending::lend(arg.raw, &info, false)?;
                // SAFETY: `T` is laid out as the buffer's elements (only an
                // array item names a layout); `len` of them, which no one
                // writes while the call's shared borrow lasts, outliving 'b.
                return Ok(unsafe { std::slice::from_raw_parts(info.data as *const T, info.len) });
            }
            if let Some((data, len)) = array_data(arg.value(), layout.0) {
                // SAFETY: `T` is an array item laid out as the array's
                // elements (only an array item names a layout), `len` of
                // them live for the call.
                let items: Vec<T> = unsafe { crate::collections::read_elements(data, len) };
                return Ok(arg.hold(items, |items| items.as_slice()));
            }
        }
        let items = <Vec<T> as FromClorus<'b>>::from_clorus(arg.value())?;
        Ok(arg.hold(items, |items| items.as_slice()))
    }
}

/// A `&mut [T]` parameter given a buffer of `T`s (`rust/buffer`): its own
/// elements, lent exclusively for the call (see `lending`). Given a Java
/// primitive array of `T`s (`read_exact` given a `byte-array`): a copy of
/// its elements, written
/// back to the array when the call ends, so the array holds what Rust
/// wrote, as a Java method filling an array leaves it. A copy, never the
/// array's own elements: two arguments that are the same array are two
/// copies, not two `&mut` to one place.
impl<'b, T: ArrayItem> FromArg<'b> for &'b mut [T] {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        // A buffer of `T`s: its own elements, borrowed exclusively.
        if let Some(info) = crate::lending::buffer_of(arg.raw, T::ELEMENT) {
            crate::lending::lend(arg.raw, &info, true)?;
            // SAFETY: `len` `T`s (see `ArrayItem`) no one else reads or
            // writes while the call's exclusive borrow lasts, outliving 'b.
            return Ok(unsafe { std::slice::from_raw_parts_mut(info.data as *mut T, info.len) });
        }
        let value = arg.value();
        let Some((data, len)) = array_data(value, T::ELEMENT) else {
            return Err(Error::expected(T::ARRAY, value));
        };
        // SAFETY: `len` `T`s (see `ArrayItem`), live for the call.
        let items = unsafe { crate::collections::read_elements(data, len) };
        Ok(arg.hold_mut(WrittenBack { array: arg.raw, items }, |back| back.items.as_mut_slice()))
    }
}

/// A copy of an array's elements, written back to it when dropped.
struct WrittenBack<T: ArrayItem> {
    array: RawValue,
    items: Vec<T>,
}

impl<T: ArrayItem> Drop for WrittenBack<T> {
    fn drop(&mut self) {
        // SAFETY: the array is the call's argument, live until the call
        // ends, after this; its size never changes, so it holds as many.
        let value = unsafe { Value::from_raw(self.array) };
        if let Some((data, len)) = array_data(value, T::ELEMENT) {
            let n = len.min(self.items.len());
            unsafe { crate::collections::write_elements(data, &self.items[..n]) };
        }
    }
}

/// A Rust value an owned conversion makes for a `&T` parameter given a
/// Clorus value rather than a handle: `&String` given a string, `&Vec<i64>`
/// given a vector.
pub(crate) fn owned_for_reference<T: 'static>(value: Value<'_>) -> Option<Result<Box<T>, Error>> {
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

/// How a value Rust lends Clorus code is passed where Rust takes what it
/// derefs to (gpui's `Context<'_, V>` where `&mut App` is taken): the
/// borrow of its slot, kept for the call, and the target it lends.
type DerefFn = unsafe fn(RawValue, bool) -> Option<Result<(Kept, *mut c_void), Error>>;

/// The lent types that deref to a type with no lifetimes, by that type's
/// key (see [`lent_deref`]).
static DEREFS: Mutex<Vec<(u64, DerefFn)>> = Mutex::new(Vec::new());

/// Let a value of the type `ty` returns that Rust lends Clorus code for a
/// call be passed, while its call runs, where Rust takes `&` or `&mut` of
/// what it derefs to, as Rust's deref coercion passes it (gpui's
/// `Context<'_, V>` where `&mut App` is taken): the bridge says so of each
/// lent type whose `Deref::Target` `rustc` names with no lifetimes, so
/// nothing it lends outlives the call (`ty` is never called). Its own
/// lifetimes do not matter: `deref` is the same code whatever they are.
pub fn lent_deref<T: std::ops::DerefMut>(_ty: impl FnOnce() -> T)
where
    T::Target: Sized,
{
    let mut derefs = DEREFS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry: (u64, DerefFn) = (type_key::<T::Target>(), deref_lent::<T>);
    if !derefs.iter().any(|(key, f)| *key == entry.0 && std::ptr::fn_addr_eq(*f, entry.1)) {
        derefs.push(entry);
    }
}

/// The target of a `T` Rust lent Clorus code, borrowed `&mut` if `mutable`
/// else `&`, if `raw` is one whose call runs; with the slot's borrow, which
/// the [`Arg`] keeps for the call.
///
/// # Safety
/// `raw` is live for the call, and the borrow is dropped before it ends.
unsafe fn deref_lent<T: std::ops::DerefMut>(raw: RawValue, mutable: bool) -> Option<Result<(Kept, *mut c_void), Error>>
where
    T::Target: Sized,
{
    fn kept<H>(held: H) -> (Kept, *mut H) {
        let raw: *mut H = Box::into_raw(Box::new(held));
        let erased: *mut dyn Held = raw;
        // SAFETY: as in `Arg::keep`: what is held borrows only the
        // argument's value, and is dropped with the `Arg`.
        (Kept(unsafe { std::mem::transmute::<*mut dyn Held, *mut (dyn Held + 'static)>(erased) }), raw)
    }
    let slot = any_slot_of::<T>(unsafe { Value::from_raw(raw) }).filter(|slot| slot.loan.is_some())?;
    Some(if mutable {
        slot.write().map(|borrow| {
            let (held, borrow) = kept(borrow);
            // SAFETY: `borrow` lives in `held`, never moved, until the call ends.
            (held, unsafe { &mut **borrow }.deref_mut() as *mut T::Target as *mut c_void)
        })
    } else {
        slot.read().map(|borrow| {
            let (held, borrow) = kept(borrow);
            // SAFETY: as above.
            (held, unsafe { &**borrow }.deref() as *const T::Target as *mut c_void)
        })
    })
}

/// A `T`, borrowed `&mut` if `mutable` else `&`, that `value` derefs to: a
/// value Rust lent Clorus code (see [`lent_deref`]), its borrow kept by
/// `arg` for the call.
fn deref_target<T: 'static>(arg: &Arg, mutable: bool) -> Option<Result<*mut T, Error>> {
    let derefs: Vec<DerefFn> = {
        let derefs = DEREFS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        derefs.iter().filter(|(key, _)| *key == type_key::<T>()).map(|(_, f)| *f).collect()
    };
    derefs.into_iter().find_map(|f| unsafe { f(arg.raw, mutable) }).map(|found| {
        found.map(|(held, target)| {
            arg.held.borrow_mut().push(held);
            target as *mut T
        })
    })
}

/// A `&T` parameter: a handle of a `T`, its value borrowed `&` for the call;
/// a value Rust lent Clorus code that derefs to a `T`; or, for a type with
/// a Clojure meaning, a value converted for it.
impl<'b, T: 'static> FromArg<'b> for &'b T {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let value = arg.value();
        if let Some(slot) = passed_slot_of::<T>(value) {
            let borrow = slot.read()?;
            return Ok(arg.hold(borrow, |borrow| &**borrow));
        }
        if let Some(target) = deref_target::<T>(arg, false) {
            // SAFETY: the borrow it is reached by is kept until `arg` drops.
            return Ok(unsafe { &*target? });
        }
        match owned_for_reference::<T>(value) {
            Some(made) => Ok(arg.hold(made?, |made| &**made)),
            None => Err(lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))),
        }
    }
}

/// A `&mut T` parameter: a handle of a `T`, its value borrowed `&mut` for
/// the call; or a value Rust lent Clorus code that derefs to a `T`.
impl<'b, T: 'static> FromArg<'b> for &'b mut T {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        let value = arg.value();
        let Some(slot) = passed_slot_of::<T>(value) else {
            if let Some(target) = deref_target::<T>(arg, true) {
                // SAFETY: the `&mut` borrow it is reached by is kept until `arg` drops.
                return Ok(unsafe { &mut *target? });
            }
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

/// An argument for a parameter taking a `&'static str` (gpui's
/// `debug_bounds`, a Rust program's literal): the string, interned. One
/// copy of each distinct string lives as long as the program, as Clojure
/// keeps one of each keyword: what is kept grows with the strings passed,
/// not with the calls passing them.
pub fn interned(arg: &Arg) -> Result<&'static str, Error> {
    static INTERNED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> = std::sync::OnceLock::new();
    let text: &str = arg_at(arg)?;
    let mut interned = INTERNED.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(kept) = interned.get(text) {
        return Ok(kept);
    }
    let kept: &'static str = Box::leak(text.to_owned().into_boxed_str());
    interned.insert(kept);
    Ok(kept)
}

/// An argument for a parameter taking a `T` by value, given a handle of a
/// `T` that cannot be copied: the value itself, as a method taking `self`
/// takes it, so the handle holds it no more and using it again says so.
pub fn taken<T: 'static>(arg: &Arg) -> Result<T, Error> {
    let value = arg.value();
    let taken = match slot_of::<T>(value) {
        Some(slot) => slot.take(Taker::Argument { callee: arg.callee, position: arg.position }),
        None => Err(lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))),
    };
    taken.map_err(|error| arg.named(error))
}

/// An argument for a parameter taking a `T` by value, given a handle of a
/// `T`: a copy of its value, as a Clojure value is never consumed.
pub fn cloned<T: Clone + 'static>(arg: &Arg) -> Result<T, Error> {
    arg_at::<&T>(arg).cloned()
}

/// The type a hinted argument is passed as (`(f ^"vals::Zone" z)`), for
/// [`hinted!`]: a value converted to it where it is one Clorus converts to
/// (`Vec<i64>`), else a copy of a handle's value of it, else that value
/// taken from the handle, as an unhinted argument of that type would be.
pub struct Hinted<T>(std::marker::PhantomData<fn() -> T>);

impl<T> Hinted<T> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Hinted(std::marker::PhantomData)
    }
}

impl<T> Clone for Hinted<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Hinted<T> {}

/// [`Hinted`]'s first way: a type Clorus converts to.
pub trait HintConverted<'b, T> {
    fn pass(self, arg: &'b Arg) -> Result<T, Error>;
}

impl<'b, T: FromArg<'b>> HintConverted<'b, T> for &&Hinted<T> {
    fn pass(self, arg: &'b Arg) -> Result<T, Error> {
        arg_at(arg)
    }
}

/// [`Hinted`]'s second way: a copy of a handle's value.
pub trait HintCopied<T> {
    fn pass(self, arg: &Arg) -> Result<T, Error>;
}

impl<T: Clone + 'static> HintCopied<T> for &Hinted<T> {
    fn pass(self, arg: &Arg) -> Result<T, Error> {
        cloned(arg)
    }
}

/// [`Hinted`]'s last way: a handle's value taken, using the handle up.
pub trait HintTaken<T> {
    fn pass(self, arg: &Arg) -> Result<T, Error>;
}

impl<T: 'static> HintTaken<T> for Hinted<T> {
    fn pass(self, arg: &Arg) -> Result<T, Error> {
        taken(arg)
    }
}

/// An argument passed as the Rust type `$ty` the code hints, the first of
/// [`Hinted`]'s ways that fits the type: chosen at compile time, by which
/// traits `$ty` has (autoref dispatch, as in `returned!`).
#[macro_export]
macro_rules! hinted {
    ($ty:ty, $arg:expr) => {{
        #[allow(unused_imports)]
        use $crate::{HintConverted as _, HintCopied as _, HintTaken as _};
        (&&$crate::Hinted::<$ty>::new()).pass($arg)
    }};
}

/// The value a handle holds, of the type `ty` returns (never run), for a
/// type the program has passed where Rust takes any type it converts from
/// (`impl Into<Fill>` given an `Rgba`, `impl IntoElement` given a `Div`):
/// passed as [`passed_like!`] says.
pub fn hint_like<T>(_ty: impl FnOnce() -> T) -> Hinted<T> {
    Hinted::new()
}

/// A handle's value passed where Rust takes any type it converts from, of
/// the type `$ty` returns: a copy of it, as a Clojure value is never
/// consumed, when its type can be copied (an `Rgba`); else the value
/// itself, taken from the handle, as Rust moves a value it cannot copy (a
/// gpui `Div` given to `child`, as calling `flex` on one takes it): using
/// the handle again then says so. Chosen at compile time, as in
/// [`hinted!`].
#[macro_export]
macro_rules! passed_like {
    ($arg:expr, $ty:expr) => {{
        #[allow(unused_imports)]
        use $crate::{HintCopied as _, HintTaken as _};
        (&$crate::hint_like($ty)).pass($arg)
    }};
}

/// Whether `raw` is a handle of the type `ty` returns (never run).
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn holds_like<T: 'static>(raw: RawValue, _ty: impl FnOnce() -> T) -> bool {
    slot_of::<T>(unsafe { Value::from_raw(raw) }).is_some()
}

/// Whether `raw` is a collection (a vector, seq, set, array or nil) whose
/// items are all of `kind`: which of a generic argument's `Vec` ways it
/// takes. An empty one takes any.
///
/// # Safety
/// `raw` is a live value for the call.
pub unsafe fn items_are(raw: RawValue, kind: Kind) -> bool {
    let value = unsafe { Value::from_raw(raw) };
    if !matches!(value.kind(), Kind::Vector | Kind::Seq | Kind::Set | Kind::Array | Kind::Nil) {
        return false;
    }
    // An item of another kind stops the walk. One that raises (a lazy seq
    // throwing) leaves it taken, so converting it rethrows the exception.
    let mut all = true;
    let _ = value.each_item(|item| {
        all = item.kind() == kind;
        if all { Ok(()) } else { Err(Error::New { kind: ErrorKind::Cast, message: String::new() }) }
    });
    all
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
    T::from_clorus(unsafe { Value::from_raw(raw) })
}
