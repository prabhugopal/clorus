//! Clojure's delays, promises, futures and volatiles: values read with
//! `deref`. A delay runs its thunk once, on first deref, and caches the
//! result (an exception too, as Clojure's Delay does); a promise is
//! delivered once and deref blocks until then; a future runs its thunk on
//! another thread; a volatile is a mutable box without atomic updates.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::once::{Completion, OnceCell};
use crate::error::{raise, Kind};
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// A value set at most once, which readers can wait for.
pub struct Slot {
    value: Mutex<Option<*mut Value>>,
    set: Condvar,
}

impl Slot {
    fn new() -> Self {
        Self { value: Mutex::new(None), set: Condvar::new() }
    }

    /// Set the value (the slot retains it) unless it was set: whether it was.
    unsafe fn fill(&self, v: *mut Value) -> bool {
        let mut value = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if value.is_some() {
            return false;
        }
        if !v.is_null() {
            unsafe { clorus_retain(v) };
        }
        *value = Some(v);
        self.set.notify_all();
        true
    }

    fn is_set(&self) -> bool {
        self.value.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The value (owned by the caller), waiting at most `timeout` for it.
    unsafe fn wait(&self, timeout: Option<Duration>) -> Option<*mut Value> {
        let guard = self.value.lock().unwrap_or_else(|e| e.into_inner());
        let guard = match timeout {
            None => self.set.wait_while(guard, |v| v.is_none()).unwrap_or_else(|e| e.into_inner()),
            Some(limit) => {
                self.set.wait_timeout_while(guard, limit, |v| v.is_none()).unwrap_or_else(|e| e.into_inner()).0
            }
        };
        let v = (*guard)?;
        if !v.is_null() {
            unsafe { clorus_retain(v) };
        }
        Some(v)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(v) = *self.value.get_mut().unwrap_or_else(|e| e.into_inner()) {
            if !v.is_null() {
                unsafe { clorus_release(v) };
            }
        }
    }
}

/// Whether a future was cancelled, and what stops its work when it is: a
/// hook the bridge registers for an async Rust call (dropping the Rust
/// future), none for `(future ...)`, whose thread runs to its end.
#[derive(Default)]
pub(crate) struct Cancel {
    cancelled: bool,
    hook: Option<CancelHook>,
}

/// A bridge's hook, released (its `drop` called) however it ends.
struct CancelHook(clorus_interop::CancelHook);

// SAFETY: the bridge's hook is callable and droppable from any thread.
unsafe impl Send for CancelHook {}

impl Drop for CancelHook {
    fn drop(&mut self) {
        unsafe { (self.0.drop)(self.0.data) }
    }
}

impl Cancel {
    fn cancelled(cancel: &Mutex<Cancel>) -> bool {
        cancel.lock().unwrap_or_else(|e| e.into_inner()).cancelled
    }
}

pub(crate) enum Deferred {
    Delay(OnceCell),
    Promise(Slot),
    /// The result, and whether the future was cancelled before it finished.
    Future(Slot, Mutex<Cancel>),
    Volatile(crate::lock::ValueSlot),
}

// The payloads are reference-counted values guarded by their locks.
unsafe impl Send for Deferred {}
unsafe impl Sync for Deferred {}

impl Deferred {
    /// Its class, as Clojure names it.
    /// The interfaces this value implements, as Clojure's: all are derefed,
    /// and all but a volatile can be asked whether they are realized.
    pub(crate) fn interfaces(&self) -> &'static [&'static str] {
        match self {
            Deferred::Volatile(_) => &["IDeref"],
            Deferred::Delay(_) => &["IDeref", "IPending"],
            // A promise or future carries metadata, as Clojure's (a reify).
            Deferred::Promise(_) | Deferred::Future(..) => &["IDeref", "IPending", "IObj"],
        }
    }

    pub fn class_name(&self) -> &'static str {
        match self {
            Deferred::Delay(_) => "clojure.lang.Delay",
            Deferred::Promise(_) => "clojure.lang.Promise",
            Deferred::Future(..) => "clojure.lang.Future",
            Deferred::Volatile(_) => "clojure.lang.Volatile",
        }
    }

    /// Is the value available without blocking (Clojure's `realized?`)?
    pub fn is_realized(&self) -> bool {
        match self {
            Deferred::Delay(cell) => cell.is_realized(),
            Deferred::Promise(slot) | Deferred::Future(slot, _) => slot.is_set(),
            Deferred::Volatile(_) => true,
        }
    }
}

impl Drop for Deferred {
    fn drop(&mut self) {
        if let Deferred::Volatile(v) = self {
            let v = v.get_mut();
            if !v.is_null() {
                unsafe { clorus_release(v) };
            }
        }
    }
}

/// A deferred value is shared by the values holding it: one `with-meta`
/// made holds the same promise or future, as Clojure's copy of a reify
/// closes over the same state.
pub(crate) unsafe fn release_deferred(ptr: *mut Deferred) {
    if !ptr.is_null() {
        drop(unsafe { Arc::from_raw(ptr as *const Deferred) });
    }
}

fn deferred_value(d: Deferred) -> *mut Value {
    Value::from_ptr(ValueTag::Deferred, Arc::into_raw(Arc::new(d)) as *mut u8)
}

/// The kind of a deferred value: a promise's or future's copy shares it,
/// to carry metadata.
pub(crate) struct DeferredType;
pub(crate) static DEFERRED: DeferredType = DeferredType;

impl crate::interfaces::ValueType for DeferredType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
}

impl crate::interfaces::IObj for DeferredType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        match unsafe { deferred_of(this) } {
            Some(Deferred::Promise(_) | Deferred::Future(..)) => {
                let ptr = unsafe { (*this).as_ptr() } as *const Deferred;
                unsafe { Arc::increment_strong_count(ptr) };
                Ok(Value::from_ptr(ValueTag::Deferred, ptr as *mut u8))
            }
            _ => Err(crate::protocols::cast_error(this, "clojure.lang.IObj")),
        }
    }
}

/// The deferred value `val` holds, if it is one.
pub(crate) unsafe fn deferred_of(val: *mut Value) -> Option<&'static Deferred> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::Deferred {
        return None;
    }
    Some(unsafe { &*((*val).as_ptr() as *const Deferred) })
}

/// `(delay body)` is `(__clorus_delay_new (fn [] body))`.
///
/// # Safety
///
/// `thunk` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_delay_new(thunk: *mut Value) -> *mut Value {
    unsafe { deferred_value(Deferred::Delay(OnceCell::new(thunk))) }
}

/// `(promise)`
#[no_mangle]
pub extern "C" fn clorus_promise_new() -> *mut Value {
    deferred_value(Deferred::Promise(Slot::new()))
}

/// `(deliver p v)`: the promise when this delivered it, nil when it had
/// already been delivered.
///
/// # Safety
///
/// `promise` and `v` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_promise_deliver(promise: *mut Value, v: *mut Value) -> *mut Value {
    match unsafe { deferred_of(promise) } {
        Some(Deferred::Promise(slot)) => {
            if unsafe { slot.fill(v) } {
                unsafe { clorus_retain(promise) };
                promise
            } else {
                Value::nil()
            }
        }
        _ => raise(Kind::IllegalArgument, "deliver expects a promise"),
    }
}

/// `(future body)` is `(__clorus_future_new (fn [] body))`: the thunk runs
/// on the cached pool (see `thread_pool::run_detached`); deref waits for its
/// result (or rethrows its exception).
///
/// # Safety
///
/// `thunk` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_future_new(thunk: *mut Value) -> *mut Value {
    let future = deferred_value(Deferred::Future(Slot::new(), Mutex::new(Cancel::default())));
    unsafe { clorus_retain(future) };
    unsafe { clorus_retain(thunk) };
    let (future_addr, thunk_addr) = (future as usize, thunk as usize);
    // The body sees the bindings in effect here, as Clojure's future.
    let bindings = crate::var::Bindings::capture();
    // On the cached pool, as Clojure's future is.
    crate::thread_pool::run_detached(move || {
        let (future, thunk) = (future_addr as *mut Value, thunk_addr as *mut Value);
        let result = bindings.run(|| unsafe { crate::function::clorus_function_call(thunk, std::ptr::null(), 0) });
        if let Some(Deferred::Future(slot, _)) = unsafe { deferred_of(future) } {
            unsafe { slot.fill(result) };
        }
        unsafe { clorus_release(result) };
        unsafe { clorus_release(thunk) };
        unsafe { clorus_release(future) };
    });
    future
}

/// A future whose result comes from elsewhere (an async Rust call): not
/// done until `complete_future` gives it one.
pub(crate) fn pending_future() -> *mut Value {
    deferred_value(Deferred::Future(Slot::new(), Mutex::new(Cancel::default())))
}

/// Give a pending future its result (borrowed), or the exception its
/// `deref` rethrows; a future already done keeps what it had.
pub(crate) unsafe fn complete_future(future: *mut Value, value: *mut Value) {
    if let Some(Deferred::Future(slot, cancel)) = unsafe { deferred_of(future) } {
        unsafe { slot.fill(value) };
        // Its work is done: nothing left to stop.
        let hook = cancel.lock().unwrap_or_else(|e| e.into_inner()).hook.take();
        drop(hook);
    }
}

/// The value `v` stands for once ready: a future's or promise's, waited
/// for (the exception its deref throws), anything else itself. Owned.
pub(crate) unsafe fn ready(v: *mut Value) -> *mut Value {
    match unsafe { deferred_of(v) } {
        Some(d @ (Deferred::Future(..) | Deferred::Promise(_))) => match unsafe { deref(d, None) } {
            Ok(Some(value)) => value,
            Ok(None) => Value::nil(),
            Err(exception) => exception,
        },
        _ => {
            unsafe { clorus_retain(v) };
            v
        }
    }
}

/// Register what stops a pending future's work when it is cancelled; one
/// already cancelled or done stops it, or releases it, at once.
pub(crate) unsafe fn on_cancel(future: *mut Value, hook: clorus_interop::CancelHook) {
    let hook = CancelHook(hook);
    let Some(Deferred::Future(slot, cancel)) = (unsafe { deferred_of(future) }) else {
        return;
    };
    let mut state = cancel.lock().unwrap_or_else(|e| e.into_inner());
    if state.cancelled {
        drop(state);
        unsafe { (hook.0.call)(hook.0.data) };
    } else if !slot.is_set() {
        state.hook = Some(hook);
    }
}

/// `(future-cancel f)`: true when `f` had not finished; its deref then
/// throws, a deref already waiting too. An async Rust call's work stops:
/// its Rust future is dropped at once, as Rust cancels. A `(future ...)`'s
/// thread is not interrupted: it runs to its end and its result is
/// discarded.
///
/// # Safety
///
/// `future` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_future_cancel(future: *mut Value) -> *mut Value {
    let Some(Deferred::Future(slot, cancel)) = (unsafe { deferred_of(future) }) else {
        return raise(Kind::IllegalArgument, "future-cancel expects a future");
    };
    let mut state = cancel.lock().unwrap_or_else(|e| e.into_inner());
    if state.cancelled || slot.is_set() {
        return Value::boolean(false);
    }
    state.cancelled = true;
    let hook = state.hook.take();
    drop(state);
    // Wake whoever waits: their deref sees it cancelled.
    unsafe { slot.fill(Value::nil()) };
    if let Some(hook) = hook {
        unsafe { (hook.0.call)(hook.0.data) };
    }
    Value::boolean(true)
}

/// `(future-cancelled? f)`
///
/// # Safety
///
/// `future` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_future_cancelled(future: *mut Value) -> *mut Value {
    unsafe {
        match deferred_of(future) {
            Some(Deferred::Future(_, cancel)) => {
                Value::boolean(Cancel::cancelled(cancel))
            }
            _ => raise(Kind::IllegalArgument, "future-cancelled? expects a future"),
        }
    }
}

/// `(volatile! v)`
///
/// # Safety
///
/// `v` is a live value (`v` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_volatile_new(v: *mut Value) -> *mut Value {
    if !v.is_null() {
        unsafe { clorus_retain(v) };
    }
    deferred_value(Deferred::Volatile(crate::lock::ValueSlot::new(v)))
}

/// `(vreset! vol v)`: sets and returns `v`.
///
/// # Safety
///
/// `volatile` and `v` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_vreset(volatile: *mut Value, v: *mut Value) -> *mut Value {
    let Some(Deferred::Volatile(slot)) = (unsafe { deferred_of(volatile) }) else {
        return raise(Kind::IllegalArgument, "vreset! expects a volatile");
    };
    if !v.is_null() {
        unsafe { clorus_retain(v) }; // the volatile's reference
        unsafe { clorus_retain(v) }; // the caller's
    }
    let old = slot.replace(v);
    if !old.is_null() {
        unsafe { clorus_release(old) };
    }
    v
}

/// `deref` of a deferred value, waiting at most `timeout` (None: no limit);
/// `Ok(None)` when the wait timed out.
pub(crate) unsafe fn deref(d: &Deferred, timeout: Option<Duration>) -> Result<Option<*mut Value>, *mut Value> {
    match d {
        Deferred::Delay(cell) => match unsafe { cell.force(Completion::Cache) } {
            Ok(v) => Ok(Some(v)),
            Err(()) => Err(raise(Kind::IllegalState, "recursive delay realization")),
        },
        Deferred::Promise(slot) => Ok(unsafe { slot.wait(timeout) }),
        Deferred::Future(slot, cancel) => {
            if Cancel::cancelled(cancel) {
                return Err(raise(Kind::IllegalState, "the future was cancelled"));
            }
            let result = unsafe { slot.wait(timeout) };
            if Cancel::cancelled(cancel) {
                if let Some(v) = result {
                    unsafe { clorus_release(v) };
                }
                return Err(raise(Kind::IllegalState, "the future was cancelled"));
            }
            match result {
                // Its code threw: as Java's Future, an ExecutionException
                // caused by what it threw.
                Some(v) if crate::error::is_exception(v) => Err(unsafe { crate::error::wrapping(Kind::Execution, v) }),
                result => Ok(result),
            }
        }
        Deferred::Volatile(slot) => Ok(Some(slot.get_owned())),
    }
}

/// `(deref ref timeout-ms timeout-val)` for promises and futures.
///
/// # Safety
///
/// `r`, `ms` and `timeout_val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_deref_timeout(r: *mut Value, ms: *mut Value, timeout_val: *mut Value) -> *mut Value {
    let Some(d) = unsafe { deferred_of(r) }.filter(|d| matches!(d, Deferred::Promise(_) | Deferred::Future(..))) else {
        return raise(Kind::IllegalArgument, "deref with a timeout expects a promise or a future");
    };
    if ms.is_null() || unsafe { crate::value::tag_of(ms) } != ValueTag::Long {
        return raise(Kind::IllegalArgument, "deref timeout must be a number of milliseconds");
    }
    let limit = Duration::from_millis(unsafe { crate::value::long_of(ms) }.max(0) as u64);
    match unsafe { deref(d, Some(limit)) } {
        Ok(Some(v)) => v,
        Ok(None) => {
            if !timeout_val.is_null() {
                unsafe { clorus_retain(timeout_val) };
            }
            timeout_val
        }
        Err(error) => error,
    }
}

/// `(realized? x)`: delays, promises, futures and lazy sequences.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_realized(x: *mut Value) -> *mut Value {
    if let Some(d) = unsafe { deferred_of(x) } {
        return Value::boolean(d.is_realized());
    }
    if !x.is_null() && unsafe { crate::value::tag_of(x) } == ValueTag::LazySeq {
        let cell = unsafe { (*x).as_lazy_seq() };
        return Value::boolean(unsafe { (*cell).is_realized() });
    }
    if let Some(p) = unsafe { crate::interfaces::type_of(x) }.pending() {
        return Value::boolean(unsafe { p.is_realized(x) });
    }
    if let Some(result) = unsafe { crate::protocols::invoke_host("clojure.lang.IPending/isRealized", x) } {
        return result;
    }
    // As Clojure's: what is not IPending cannot be cast to it.
    crate::protocols::cast_error(x, "clojure.lang.IPending")
}

/// `(__clorus_deferred_kind x)`: :delay, :promise, :future, :volatile or nil.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_deferred_kind(x: *mut Value) -> *mut Value {
    unsafe {
        let name = match deferred_of(x) {
            Some(Deferred::Delay(_)) => "delay",
            Some(Deferred::Promise(_)) => "promise",
            Some(Deferred::Future(..)) => "future",
            Some(Deferred::Volatile(_)) => "volatile",
            None => return Value::nil(),
        };
        crate::keyword::intern_keyword(name)
    }
}
