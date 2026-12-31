//! Rust values Clorus holds as handles: their classes, and how they print,
//! compare and hash as their type's traits do.

use crate::*;

/// The key [`HandleClass::type_key`] holds for `T`.
pub fn type_key<T: ?Sized>() -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    erased_type_id::<T>().hash(&mut hasher);
    hasher.finish()
}

/// The `TypeId` of `T` with its lifetimes made `'static`: one for
/// `Context<'a, V>` and `Context<'static, V>`, so a value Rust lends with a
/// lifetime has the class its type has (as dtolnay's `typeid` finds it).
/// What a lifetime allows is kept apart by how such a value is reached: see
/// [`slot_of`].
pub(crate) fn erased_type_id<T: ?Sized>() -> TypeId {
    trait NonStaticAny {
        fn type_id(&self) -> TypeId
        where
            Self: 'static;
    }
    impl<T: ?Sized> NonStaticAny for PhantomData<T> {
        fn type_id(&self) -> TypeId
        where
            Self: 'static,
        {
            TypeId::of::<T>()
        }
    }
    let phantom = PhantomData::<T>;
    let erased: &dyn NonStaticAny = &phantom;
    // SAFETY: only the type's identity is read, never a value of it; types
    // differing in lifetimes alone are one type here, by intent.
    let erased: &(dyn NonStaticAny + 'static) = unsafe { std::mem::transmute(erased) };
    erased.type_id()
}

/// What a handle holds: a Rust value, and who has it borrowed. Borrows
/// follow Rust's rules, checked as the value is used: any number of `&`,
/// or one `&mut`. A borrow another thread holds is waited for; one this
/// thread holds that conflicts is an error (Rust would not compile it), so
/// a call passing one handle as both `&mut` and `&` never deadlocks.
///
/// A value whose type is not `Send` stays on the thread that made it: used
/// from another, it is an `:illegal-state` error; dropped from another, its
/// drop is sent to its own thread, as dropping it there would be unsound
/// (see `owner_drops`).
pub struct Slot<T> {
    pub(crate) borrows: Mutex<Borrows>,
    pub(crate) released: Condvar,
    /// The thread a value that is not `Send` stays on.
    pub(crate) owner: Option<ThreadId>,
    /// Whether threads may hold `&` borrows at once (the type is `Sync`).
    pub(crate) sync: bool,
    /// None once a method taking `self` has taken it, and for a loan.
    pub(crate) value: UnsafeCell<Option<T>>,
    /// What a lent handle points at, borrowed from a call (see `Lease`).
    pub(crate) loan: Option<Loan<T>>,
}

/// A value a call lends Clorus code (`&mut Window`): reached through the
/// pointer while the call runs, dead once it returns.
pub(crate) struct Loan<T> {
    pub(crate) value: *mut T,
    pub(crate) mutable: bool,
    pub(crate) live: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

thread_local! {
    /// The loans of each call into Clorus running on this thread, innermost
    /// last (see `Lease`).
    static LEASES: std::cell::RefCell<Vec<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The span of a call into Clorus (a closure's, a reify's method's) in
/// which the references Rust passed it are lent: the handles made of them
/// die when it ends, however it ends, so Clorus code cannot use one after
/// the Rust value it points at is gone. A reference converted outside any
/// lease (an async callback's, whose function runs later) is dead at once.
pub struct Lease(());

impl Lease {
    pub fn open() -> Lease {
        // Entering Clorus code: first the drops other threads sent here.
        crate::owner_drops::drain();
        LEASES.with(|leases| leases.borrow_mut().push(Vec::new()));
        Lease(())
    }

    /// Whether a loan made now lives, registered to end with the lease.
    pub(crate) fn register() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        LEASES.with(|leases| match leases.borrow_mut().last_mut() {
            Some(loans) => {
                let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                loans.push(live.clone());
                live
            }
            None => std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let loans = LEASES.with(|leases| leases.borrow_mut().pop()).unwrap_or_default();
        for live in loans {
            live.store(false, Ordering::Release);
        }
    }
}

#[derive(Default)]
pub(crate) struct Borrows {
    /// One entry per `&` borrow, by the thread holding it.
    pub(crate) shared: Vec<ThreadId>,
    pub(crate) exclusive: Option<ThreadId>,
    /// What took the value, once taken: what using the handle again names.
    pub(crate) taken_by: Option<Taker>,
}

/// What took a handle's value by value: a function, as one of its
/// arguments; a method, as its receiver; or Rust, as the value a Clorus
/// function or reify returned to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taker {
    Argument { callee: &'static str, position: usize },
    Receiver { method: &'static str },
    Returned,
}

impl std::fmt::Display for Taker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Taker::Argument { callee, position } => write!(f, "{callee}, which takes its argument {position} by value"),
            Taker::Receiver { method } => write!(f, "{method}, which takes self by value"),
            Taker::Returned => write!(f, "Rust, as a value Clorus code returned to it"),
        }
    }
}

// SAFETY: the value is reached only through `read` and `write`, which give
// a thread `&T` only when `T` is `Sync` (`shared_sync` proves it) or no
// other thread has it borrowed, and `&mut T` only to one thread at a time;
// a value that is not `Send` is reached only from its owner thread, and
// dropped only there (see `Drop`).
unsafe impl<T> Send for Slot<T> {}
unsafe impl<T> Sync for Slot<T> {}

/// A slot dropped off the thread its value belongs to (one that is not
/// `Send`) drops the value on that thread: the value is moved there,
/// untouched, and dropped the next time the thread enters interop code
/// (see `owner_drops`). A value whose thread has ended is leaked: no
/// thread is left that may drop it.
impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        let Some(owner) = self.owner.filter(|owner| *owner != std::thread::current().id()) else { return };
        if let Some(value) = self.value.get_mut().take() {
            let object = Box::into_raw(Box::new(value)) as *mut c_void;
            // SAFETY: `object` is a `T`, which `drop_boxed::<T>` drops; it
            // is reached by nothing else.
            let _queued = unsafe { crate::owner_drops::send(owner, object, drop_boxed::<T>) };
        }
    }
}

/// Drop the `T` boxed at `object`.
unsafe fn drop_boxed<T>(object: *mut c_void) {
    drop(unsafe { Box::from_raw(object as *mut T) });
}

impl<T> Slot<T> {
    /// A value any thread may use, one thread at a time: as it is not
    /// `Sync`, a `&` borrow on one thread waits for another's to end.
    pub fn shared(value: T) -> Self
    where
        T: Send,
    {
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner: None, sync: false, value: UnsafeCell::new(Some(value)), loan: None }
    }

    /// A value any thread may use, and threads may borrow `&` at once, as
    /// it is `Sync`.
    pub fn shared_sync(value: T) -> Self
    where
        T: Send + Sync,
    {
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner: None, sync: true, value: UnsafeCell::new(Some(value)), loan: None }
    }

    /// A value that stays on this thread.
    pub fn bound(value: T) -> Self {
        crate::owner_drops::own();
        let owner = Some(std::thread::current().id());
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner, sync: false, value: UnsafeCell::new(Some(value)), loan: None }
    }

    /// A value lent by the call running on this thread, mutably or not:
    /// it stays on this thread, and lives as long as the call's lease.
    ///
    /// # Safety
    /// `value` points to a `T` that lives, and that nothing but this slot
    /// reaches (only `&`, if not `mutable`), until the lease of the call
    /// running on this thread ends (see `Lease`): the slot reaches it only
    /// until then.
    pub unsafe fn lent(value: *mut T, mutable: bool) -> Self {
        crate::owner_drops::own();
        let owner = Some(std::thread::current().id());
        let loan = Some(Loan { value, mutable, live: Lease::register() });
        Slot { borrows: Mutex::default(), released: Condvar::new(), owner, sync: false, value: UnsafeCell::new(None), loan }
    }

    /// Why a lent value cannot be reached, if it cannot: its call has
    /// returned. (A taken value is [`Slot::unreachable`]'s.)
    pub(crate) fn unavailable(&self) -> Option<Error> {
        match &self.loan {
            Some(loan) if !loan.live.load(Ordering::Acquire) => Some(Error::new(
                ErrorKind::IllegalState,
                format!(
                    "the {} was lent to Clorus code by a call that has returned, so it is gone",
                    std::any::type_name::<T>()
                ),
            )),
            Some(_) => None,
            None => None,
        }
    }

    /// Its value, borrowed or lent.
    ///
    /// # Safety
    /// The value, for a `&` borrow registered (see `read`): reached
    /// through `&` only, so the `&T` another thread may hold alongside
    /// (a `Sync` value's) stays valid.
    pub(crate) unsafe fn get_ref(&self) -> *const T {
        match &self.loan {
            Some(loan) => loan.value,
            None => (unsafe { (*self.value.get()).as_ref() }).expect("a borrow is only of a value there"),
        }
    }

    /// The value, for the one `&mut` borrow registered (see `write`).
    pub(crate) unsafe fn get_mut(&self) -> *mut T {
        match &self.loan {
            Some(loan) => loan.value,
            None => (unsafe { (*self.value.get()).as_mut() }).expect("a borrow is only of a value there"),
        }
    }

    pub(crate) fn on_its_thread(&self) -> Result<ThreadId, Error> {
        let me = std::thread::current().id();
        match self.owner {
            Some(owner) if owner != me => Err(Error::new(
                ErrorKind::IllegalState,
                format!("a {} stays on the thread that made it, as it is not Send", std::any::type_name::<T>()),
            )),
            _ => Ok(me),
        }
    }

    /// The error for a handle whose value was taken, naming what took it.
    fn taken_error(taker: Option<Taker>) -> Error {
        let by = match taker {
            Some(taker) => taker.to_string(),
            None => "a call that takes it by value".to_string(),
        };
        Error::new(ErrorKind::IllegalState, format!("the {} was taken by {by}: this handle holds nothing now", std::any::type_name::<T>()))
    }

    /// Why its value cannot be reached with `borrows` locked: as
    /// [`Slot::unavailable`], or taken.
    fn unreachable(&self, borrows: &Borrows) -> Option<Error> {
        match self.loan {
            Some(_) => self.unavailable(),
            None => self.is_taken().then(|| Self::taken_error(borrows.taken_by)),
        }
    }

    pub(crate) fn is_taken(&self) -> bool {
        // SAFETY: read with `borrows` locked, which `take` holds to change it.
        unsafe { (*self.value.get()).is_none() }
    }

    pub(crate) fn already_borrowed(&self, how: &str) -> Error {
        Error::new(ErrorKind::IllegalState, format!("the {} is already borrowed{how}", std::any::type_name::<T>()))
    }

    pub(crate) fn borrows(&self) -> MutexGuard<'_, Borrows> {
        self.borrows.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The value, borrowed `&`.
    pub fn read(&self) -> Result<SlotRef<'_, T>, Error> {
        let me = self.on_its_thread()?;
        let mut borrows = self.borrows();
        loop {
            if borrows.exclusive == Some(me) {
                return Err(self.already_borrowed(" mutably"));
            }
            let alongside = self.sync || borrows.shared.iter().all(|t| *t == me);
            if borrows.exclusive.is_none() && alongside {
                if let Some(error) = self.unreachable(&borrows) {
                    return Err(error);
                }
                borrows.shared.push(me);
                return Ok(SlotRef { slot: self, on_this_thread: std::marker::PhantomData });
            }
            borrows = self.released.wait(borrows).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The value, borrowed `&mut`.
    pub fn write(&self) -> Result<SlotMut<'_, T>, Error> {
        let me = self.on_its_thread()?;
        let mut borrows = self.borrows();
        loop {
            if borrows.exclusive == Some(me) || borrows.shared.contains(&me) {
                return Err(self.already_borrowed(""));
            }
            if borrows.exclusive.is_none() && borrows.shared.is_empty() {
                if let Some(error) = self.unreachable(&borrows) {
                    return Err(error);
                }
                if self.loan.as_ref().is_some_and(|loan| !loan.mutable) {
                    return Err(Error::new(
                        ErrorKind::IllegalState,
                        format!("the {} is lent as & by the call, so it cannot be changed", std::any::type_name::<T>()),
                    ));
                }
                borrows.exclusive = Some(me);
                return Ok(SlotMut { slot: self, on_this_thread: std::marker::PhantomData });
            }
            borrows = self.released.wait(borrows).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The value itself, taken by `taker` (a method taking `self`, or a
    /// function taking it by value): the handle holds nothing after, and
    /// using it again names `taker`.
    pub fn take(&self, taker: Taker) -> Result<T, Error> {
        if self.loan.is_some() {
            return Err(Error::new(
                ErrorKind::IllegalState,
                format!("the {} is lent by a call, so a method cannot take it by value", std::any::type_name::<T>()),
            ));
        }
        let borrowed = self.write()?;
        // SAFETY: the one borrow there is, which `borrowed` holds.
        let value = unsafe { (*self.value.get()).take() };
        self.borrows().taken_by = Some(taker);
        drop(borrowed);
        Ok(value.expect("write checked it is there"))
    }
}

/// A `&` borrow of a handle's value, on the thread that took it: neither
/// `Send` nor `Sync`, as its drop releases the borrow of the thread it
/// runs on, and a value that is not `Sync` may be reached only from there.
pub struct SlotRef<'a, T> {
    pub(crate) slot: &'a Slot<T>,
    on_this_thread: std::marker::PhantomData<*const ()>,
}

impl<T> std::ops::Deref for SlotRef<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: a `&` borrow is registered (see `Slot`).
        unsafe { &*self.slot.get_ref() }
    }
}

impl<T> Drop for SlotRef<'_, T> {
    fn drop(&mut self) {
        let me = std::thread::current().id();
        let mut borrows = self.slot.borrows();
        if let Some(at) = borrows.shared.iter().position(|t| *t == me) {
            borrows.shared.swap_remove(at);
        }
        drop(borrows);
        self.slot.released.notify_all();
    }
}

/// A `&mut` borrow of a handle's value, on the thread that took it:
/// neither `Send` nor `Sync`, as a [`SlotRef`].
pub struct SlotMut<'a, T> {
    pub(crate) slot: &'a Slot<T>,
    on_this_thread: std::marker::PhantomData<*const ()>,
}

impl<T> std::ops::Deref for SlotMut<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the one borrow there is (see `Slot`).
        unsafe { &*self.slot.get_mut() }
    }
}

impl<T> std::ops::DerefMut for SlotMut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the one borrow there is (see `Slot`); a loan's is `&mut`
        // (`write` refuses one lent as `&`).
        unsafe { &mut *self.slot.get_mut() }
    }
}

impl<T> Drop for SlotMut<'_, T> {
    fn drop(&mut self) {
        self.slot.borrows().exclusive = None;
        self.slot.released.notify_all();
    }
}

/// A Clorus value holding `slot`, of `class` (`class` describes `T`).
///
/// # Safety
/// `class` describes `T`: its `drop` is [`drop_slot::<T>`].
pub unsafe fn handle<T>(slot: Slot<T>, class: &'static HandleClass) -> Owned {
    crate::owner_drops::drain();
    let object = Box::into_raw(Box::new(slot)) as *mut c_void;
    unsafe { Owned::from_raw((api().handle)(object, class)) }
}

/// The slot of a `T` a handle holds, when it holds one: never one Rust
/// lends Clorus code for a call (see [`Slot::lent`]). Its type's key is the
/// same whatever its lifetimes, so a `T` found by type here, where `T` may
/// be chosen `'static`, could be one that borrows for less: what such a
/// value is reached by is [`lent_receiver`].
pub fn slot_of<'a, T: 'static>(value: Value<'a>) -> Option<&'a Slot<T>> {
    any_slot_of::<T>(value).filter(|slot| slot.loan.is_none())
}

/// The lent types with no lifetimes, by type key (see [`lent_passable`]).
static PASSABLE: Mutex<std::collections::BTreeSet<u64>> = Mutex::new(std::collections::BTreeSet::new());

/// Let a value of the type `ty` returns that Rust lends Clorus code for a
/// call (gpui's `&mut App`) be passed to another Rust call taking `&T` or
/// `&mut T` while its call runs, as Rust passes it on: the bridge says so
/// of each lent type `rustc` names with no lifetimes (`ty` is never
/// called). One with lifetimes (`Context<'_, V>`) never is: its type key
/// is the same whatever its lifetimes (see [`erased_type_id`]), so a
/// parameter of the type with longer ones would find it.
pub fn lent_passable<T>(_ty: impl FnOnce() -> T) {
    PASSABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(type_key::<T>());
}

/// The slot of a `T` a handle holds, or of one Rust lends Clorus code
/// whose type may be passed on (see [`lent_passable`]): what a `&T` or
/// `&mut T` parameter takes.
pub(crate) fn passed_slot_of<'a, T: 'static>(value: Value<'a>) -> Option<&'a Slot<T>> {
    any_slot_of::<T>(value).filter(|slot| {
        slot.loan.is_none() || PASSABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&type_key::<T>())
    })
}

pub(crate) fn any_slot_of<'a, T>(value: Value<'a>) -> Option<&'a Slot<T>> {
    let object = unsafe { (api().handle_of)(value.raw, type_key::<T>()) };
    // SAFETY: a handle of `T`'s type key holds a `Slot<T>` (see `handle`).
    (!object.is_null()).then(|| unsafe { &*(object as *const Slot<T>) })
}

/// Why `value` cannot be passed where Rust takes a `T` (or a reference to
/// one): it is a `T` Rust lent Clorus code for a call, which Rust takes
/// only by reference, and only when its type has no lifetimes (see
/// [`lent_passable`]).
pub(crate) fn lent_refused<T>(value: Value<'_>) -> Option<Error> {
    any_slot_of::<T>(value).filter(|slot| slot.loan.is_some()).map(|_| {
        let passable = PASSABLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&type_key::<T>());
        let why = if passable { "so Rust takes it by reference, never by value" } else { "and its type borrows for that call, so it cannot be passed to Rust" };
        Error::new(ErrorKind::IllegalState, format!("the {} is lent to Clorus code by the call running, {why}", std::any::type_name::<T>()))
    })
}

/// The `drop` of a [`HandleClass`] for `T`.
///
/// # Safety
/// `object` is a `Box<Slot<T>>` made by [`handle`].
pub unsafe extern "C" fn drop_slot<T>(object: *mut c_void) {
    // Its value, if it is not Send and this is not its thread, is dropped
    // on its own (see `Drop for Slot`).
    drop(unsafe { Box::from_raw(object as *mut Slot<T>) });
    crate::owner_drops::drain();
}

/// Make `(.name handle args…)` on a handle of `T` call `f`, `T` being the
/// type `ty` returns (`ty` is never called: it names the type).
///
/// # Safety
/// `f` treats its receiver as a handle of `T`.
pub unsafe fn add_method<T: 'static>(_ty: impl FnOnce() -> T, name: &'static str, arity: usize, f: MethodFn) {
    unsafe { (api().add_method)(type_key::<T>(), name.as_ptr(), name.len(), arity, f) }
}

/// The slot of the handle a method is called on, `T` being the type `ty`
/// returns (`ty` is never called: it names the type).
///
/// # Safety
/// `receiver` is live for the call.
pub unsafe fn receiver<'a, T: 'static>(receiver: RawValue, _ty: impl FnOnce() -> T) -> Result<&'a Slot<T>, Error> {
    let value = unsafe { Value::from_raw(receiver) };
    slot_of::<T>(value).ok_or_else(|| lent_refused::<T>(value).unwrap_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value)))
}

/// The receiver of a method, whether a handle of its type or a value Rust
/// lent Clorus code. A type with lifetimes (`Context<'_, V>`) is only ever
/// lent, for a call: its slot is reached while the call runs (the loan says
/// when it has returned), whatever lifetimes `T` is named with here, since
/// a type's key is the same whatever its lifetimes (see [`erased_type_id`]).
///
/// # Safety
/// `receiver` is a live value for the call. When `T` has lifetimes, the
/// method's value borrows none of them: the bridge refuses a method whose
/// value `rustc` names with lifetimes, so nothing the call lent is kept
/// past it.
pub unsafe fn lent_receiver<'a, T>(receiver: RawValue, _ty: impl FnOnce() -> T) -> Result<&'a Slot<T>, Error> {
    let value = unsafe { Value::from_raw(receiver) };
    any_slot_of::<T>(value).ok_or_else(|| Error::expected(&format!("a {}", std::any::type_name::<T>()), value))
}

/// A value of any type, for code that is type-checked and never run: it
/// names what a call returns without making the call.
/// What a step of an iterator returns at its end (see [`clojure::Step`]).
pub fn end() -> Owned {
    unsafe { Owned::from_raw((api().end)()) }
}

/// Write `text` to `write`: what a class's `display` and `debug` do.
///
/// # Safety
/// `write` and `context` are the runtime's.
pub unsafe fn write_text(context: *mut c_void, write: WriteFn, text: &str) {
    unsafe { write(context, text.as_ptr(), text.len()) };
}

/// The value a class function is given, borrowed `&`, or why it cannot be.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub(crate) unsafe fn read_object<'a, T>(object: *mut c_void) -> Result<SlotRef<'a, T>, Error> {
    unsafe { (*(object as *const Slot<T>)).read() }
}

pub(crate) fn unreadable(error: Error) -> String {
    match error {
        Error::New { message, .. } | Error::Returned { message, .. } => format!("<{message}>"),
        Error::Raised(_) => "<unreadable>".to_string(),
    }
}

/// The `display` of a [`HandleClass`] for a `T: Display`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn display_of<T: std::fmt::Display>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    let text = unsafe { read_object::<T>(object) }.map(|v| v.to_string()).unwrap_or_else(unreadable);
    unsafe { write_text(context, write, &text) };
}

/// The `debug` of a [`HandleClass`] for a `T: Debug`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn debug_of<T: std::fmt::Debug>(object: *mut c_void, context: *mut c_void, write: WriteFn) {
    let text = unsafe { read_object::<T>(object) }.map(|v| format!("{:?}", *v)).unwrap_or_else(unreadable);
    unsafe { write_text(context, write, &text) };
}

/// The `eq` of a [`HandleClass`] for a `T: PartialEq`: false when either
/// cannot be read now.
///
/// # Safety
/// Both are `Slot<T>`s held by handles.
pub unsafe extern "C" fn eq_of<T: PartialEq>(a: *mut c_void, b: *mut c_void) -> bool {
    match (unsafe { read_object::<T>(a) }, unsafe { read_object::<T>(b) }) {
        (Ok(a), Ok(b)) => *a == *b,
        _ => false,
    }
}

/// The `hash` of a [`HandleClass`] for a `T: Hash`.
///
/// # Safety
/// `object` is a `Slot<T>` held by a handle.
pub unsafe extern "C" fn hash_of<T: Hash>(object: *mut c_void) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Ok(value) = unsafe { read_object::<T>(object) } {
        value.hash(&mut hasher);
    }
    hasher.finish()
}

/// The `compare` of a [`HandleClass`] for a `T: PartialOrd`.
///
/// # Safety
/// Both are `Slot<T>`s held by handles.
pub unsafe extern "C" fn compare_of<T: PartialOrd>(a: *mut c_void, b: *mut c_void) -> i32 {
    let (Ok(a), Ok(b)) = (unsafe { read_object::<T>(a) }, unsafe { read_object::<T>(b) }) else { return 2 };
    match (*a).partial_cmp(&*b) {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Equal) => 0,
        Some(std::cmp::Ordering::Greater) => 1,
        None => 2,
    }
}
