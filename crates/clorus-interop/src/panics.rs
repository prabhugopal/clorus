//! Running a Rust call: its result, an `Err` or a panic as a Clorus
//! exception, and an exception thrown through Rust code back out.

use crate::*;

thread_local! {
    pub(crate) static PANIC_MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// How many [`call`]s, callbacks and futures this thread is running
    /// with panics caught: where a panic's message is kept for Clorus,
    /// not printed.
    pub(crate) static CATCHING: Cell<usize> = const { Cell::new(0) };
    /// What was last set unwinding through Rust on this thread toward a
    /// [`call`], and whether it still is: its payload holds the `Arc`, so
    /// once any code catches it and drops it, it is no longer unwinding.
    pub(crate) static UNWINDING: RefCell<Option<(Unwinding, std::sync::Weak<()>)>> = const { RefCell::new(None) };
}

/// A Clorus exception, or a Rust panic's message, unwinding through Rust.
pub(crate) enum Unwinding {
    Exception(Owned),
    Panic(String),
}

impl Unwinding {
    pub(crate) fn text(self) -> String {
        match self {
            Unwinding::Exception(exception) => {
                let report = unsafe { Owned::from_raw((api().report)(exception.borrow().raw())) };
                report.borrow().as_str().unwrap_or("an exception").to_string()
            }
            Unwinding::Panic(message) => message,
        }
    }
}

/// `body`, run with panics caught: one that panics keeps its message for
/// Clorus to raise, and nothing it was unwinding is left in flight.
pub(crate) fn catching<T>(body: impl FnOnce() -> T) -> std::thread::Result<T> {
    quiet_panics();
    struct Depth;
    impl Drop for Depth {
        fn drop(&mut self) {
            CATCHING.with(|c| c.set(c.get() - 1));
        }
    }
    // Nothing of a call unwinds as another starts: what is left was caught
    // by Rust code (a task runtime catching its tasks' panics).
    UNWINDING.with(|u| u.borrow_mut().take());
    CATCHING.with(|c| c.set(c.get() + 1));
    let depth = Depth;
    let outcome = catch_unwind(AssertUnwindSafe(body));
    drop(depth);
    UNWINDING.with(|u| u.borrow_mut().take());
    outcome
}

/// Mark `unwinding` as unwinding on this thread, for as long as the `Arc`
/// returned, which its payload holds, is alive.
pub(crate) fn unwinding(unwinding: Unwinding) -> std::sync::Arc<()> {
    let alive = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&alive);
    UNWINDING.with(|u| *u.borrow_mut() = Some((unwinding, weak)));
    alive
}

/// Unwind with `payload` again, a callback's exception or a panic, to the
/// [`call`] below.
pub(crate) fn rethrow(payload: Box<dyn std::any::Any + Send>) -> ! {
    let payload = match payload.downcast::<Thrown>() {
        Ok(thrown) => {
            let weak = std::sync::Arc::downgrade(&thrown.1);
            UNWINDING.with(|u| *u.borrow_mut() = Some((Unwinding::Exception(thrown.0.clone()), weak)));
            std::panic::resume_unwind(thrown)
        }
        Err(payload) => payload,
    };
    let message = match payload.downcast_ref::<Panicked>() {
        Some(panicked) => panicked.message.clone(),
        None => PANIC_MESSAGE
            .with(|m| m.borrow().clone())
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a Rust panic".to_string()),
    };
    let alive = unwinding(Unwinding::Panic(message.clone()));
    std::panic::resume_unwind(Box::new(Panicked { message, _alive: alive }))
}

/// A Rust panic carried through a callback to the [`call`] below, which
/// raises its message.
pub(crate) struct Panicked {
    pub(crate) message: String,
    /// Held while it unwinds (see `UNWINDING`).
    pub(crate) _alive: std::sync::Arc<()>,
}

/// Run an adapter's body: its result, owned, or the exception for Clorus
/// to throw: the `Error` it returned, or a panic's message. A panic never
/// unwinds into Clorus.
pub fn call(body: impl FnOnce() -> Result<Owned, Error>) -> RawValue {
    // In the executor's context, as Rust code under its runtime is.
    let mut body = Some(body);
    let mut outcome = None;
    (executor().enter)(&mut || {
        let body = body.take().expect("called once");
        // The buffers the arguments borrow, lent until the call ends.
        outcome = Some(catching(move || {
            let _lent = crate::lending::Call::enter();
            body()
        }))
    });
    match outcome.expect("enter runs its function") {
        Ok(Ok(value)) => value.into_raw(),
        Ok(Err(error)) => error.into_exception(),
        Err(payload) => {
            let payload = match payload.downcast::<Thrown>() {
                Ok(thrown) => return thrown.0.into_raw(),
                Err(payload) => payload,
            };
            if let Some(panicked) = payload.downcast_ref::<Panicked>() {
                PANIC_MESSAGE.with(|m| m.borrow_mut().take());
                return Error::new(ErrorKind::Runtime, panicked.message.clone()).into_exception();
            }
            let message = PANIC_MESSAGE
                .with(|m| m.borrow_mut().take())
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a Rust panic".to_string());
            Error::new(ErrorKind::Runtime, message).into_exception()
        }
    }
}

/// A Clorus exception unwinding through Rust: what a [`Function`] raised,
/// carried to the [`call`] that called the Rust code calling it, which
/// raises it again, unchanged.
pub(crate) struct Thrown(Owned, std::sync::Arc<()>);

// SAFETY: a Clorus value may be used from any thread.
unsafe impl Send for Thrown {}

/// Unwind with `exception`, to the [`call`] below.
pub(crate) fn throw(exception: Owned) -> ! {
    let alive = unwinding(Unwinding::Exception(exception.clone()));
    // `resume_unwind`, not `panic!`: no panic hook runs, nothing is printed.
    std::panic::resume_unwind(Box::new(Thrown(exception, alive)))
}
