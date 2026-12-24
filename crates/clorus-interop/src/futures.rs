//! Async Rust calls: the executor their futures run on, and their results
//! as Clorus futures.

use crate::*;

/// A future run for an async call: its output already sent where it goes.
pub type Task = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
/// The same, for a future that is not `Send`, run on the calling thread.
pub type LocalTask<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>>;

/// What runs the futures of async Rust calls. The default runs each on a
/// thread of its own; a bridge whose crates use tokio installs tokio's
/// runtime, as tokio's futures need (see [`set_executor`]).
#[derive(Clone, Copy)]
pub struct Executor {
    /// Run a task to its end, returning at once.
    pub spawn: fn(Task),
    /// Run a task to its end before returning.
    pub block_on: for<'a> fn(LocalTask<'a>),
    /// Run a call in the executor's context: tokio's, so a call creating a
    /// timer or a socket (`tokio::time::interval`) finds its runtime, as
    /// code under `#[tokio::main]` does.
    pub enter: fn(&mut dyn FnMut()),
}

pub(crate) static EXECUTOR: std::sync::OnceLock<Executor> = std::sync::OnceLock::new();

/// Install the executor async calls run on, once, when the bridge is
/// loaded, before any call is made: false when one is already installed.
pub fn set_executor(executor: Executor) -> bool {
    EXECUTOR.set(executor).is_ok()
}

/// Run async calls on one tokio runtime, started when the first is made:
/// for a bridge whose crates use tokio, whose futures need its runtime.
/// One per process, as every bridge library of it shares this crate.
#[cfg(feature = "tokio")]
pub fn run_on_tokio() {
    fn runtime() -> &'static tokio::runtime::Runtime {
        static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("clorus-tokio")
                .build()
                .expect("could not start tokio's runtime")
        })
    }
    set_executor(Executor {
        spawn: |task| {
            runtime().spawn(task);
        },
        block_on: |task| runtime().block_on(task),
        enter: |call| {
            let _context = runtime().enter();
            call()
        },
    });
}

pub(crate) fn executor() -> &'static Executor {
    EXECUTOR.get_or_init(|| Executor {
        spawn: |task| {
            std::thread::Builder::new()
                .name("clorus-async".to_string())
                .spawn(move || block_on(task))
                .expect("could not start a thread for an async call");
        },
        block_on: |task| block_on(task),
        enter: |call| call(),
    })
}

/// Run `future` to its end on this thread, parking it while it waits.
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = std::pin::pin!(future);
    let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::park();
    }
}

/// A future polled with panics caught: its output, or what it panicked
/// with, for [`call`] to raise.
pub(crate) struct CatchPanic<F>(F);

impl<F: std::future::Future> std::future::Future for CatchPanic<F> {
    type Output = std::thread::Result<F::Output>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        // SAFETY: the future is never moved out of its pin.
        let future = unsafe { self.map_unchecked_mut(|s| &mut s.0) };
        match catching(|| future.poll(cx)) {
            Ok(std::task::Poll::Ready(output)) => std::task::Poll::Ready(Ok(output)),
            Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
            Err(payload) => std::task::Poll::Ready(Err(payload)),
        }
    }
}

/// The Clorus value of a future's outcome: its output, converted, or the
/// exception its `Err`, its panic or a Clorus exception through it is.
pub(crate) fn outcome<T>(output: std::thread::Result<T>, convert: dispatch::Convert<T>) -> RawValue {
    call(move || match output {
        Ok(output) => convert(output),
        Err(payload) => rethrow(payload),
    })
}

/// Whether a future's Clorus side cancelled it, and the waker of the task
/// running it, to wake when it is.
#[derive(Default)]
pub(crate) struct Cancelled {
    pub(crate) cancelled: std::sync::atomic::AtomicBool,
    pub(crate) waker: std::sync::Mutex<Option<std::task::Waker>>,
}

impl Cancelled {
    /// The hook the runtime calls on `future-cancel`: it sets the flag and
    /// wakes the task, whose next poll ends it.
    pub(crate) fn hook(this: &std::sync::Arc<Self>) -> CancelHook {
        unsafe extern "C" fn call(data: *mut c_void) {
            let this = &*(data as *const Cancelled);
            this.cancelled.store(true, Ordering::SeqCst);
            if let Some(waker) = this.waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                waker.wake();
            }
        }
        unsafe extern "C" fn release(data: *mut c_void) {
            drop(std::sync::Arc::from_raw(data as *const Cancelled));
        }
        CancelHook { call, drop: release, data: std::sync::Arc::into_raw(this.clone()) as *mut c_void }
    }
}

/// A future that ends, unfinished (None), once it is cancelled: dropping
/// what it runs, as Rust cancels a future.
pub(crate) struct Cancellable<F> {
    pub(crate) future: F,
    pub(crate) cancelled: std::sync::Arc<Cancelled>,
}

impl<F: std::future::Future> std::future::Future for Cancellable<F> {
    type Output = Option<F::Output>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        // SAFETY: the future is never moved out of its pin.
        let this = unsafe { self.get_unchecked_mut() };
        let cancelled = || this.cancelled.cancelled.load(Ordering::SeqCst);
        if cancelled() {
            return std::task::Poll::Ready(None);
        }
        *this.cancelled.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        // Cancelled while the waker was stored: the hook found none to wake.
        if cancelled() {
            return std::task::Poll::Ready(None);
        }
        let future = unsafe { std::pin::Pin::new_unchecked(&mut this.future) };
        future.poll(cx).map(Some)
    }
}

/// A pending Clorus future, completed with `future`'s outcome once it is
/// done, as the executor runs it; `future-cancel` drops `future`.
pub fn spawn_future<F>(future: F, convert: dispatch::Convert<F::Output>) -> Owned
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    // SAFETY: the runtime returns a new future, owned.
    let pending = unsafe { Owned::from_raw((api().future_pending)()) };
    let cancelled = std::sync::Arc::new(Cancelled::default());
    unsafe { (api().future_on_cancel)(pending.borrow().raw(), Cancelled::hook(&cancelled)) };
    let completion = Completion(pending.clone());
    let future = Cancellable { future: CatchPanic(future), cancelled };
    (executor().spawn)(Box::pin(async move {
        match future.await {
            Some(output) => completion.complete(outcome(output, convert)),
            // Cancelled: the Clorus future says so already.
            None => drop(completion),
        }
    }));
    pending
}


/// A pending future, completed from the thread its task ends on.
pub(crate) struct Completion(Owned);

// SAFETY: a Clorus value may be used from any thread.
unsafe impl Send for Completion {}

impl Completion {
    /// Complete it with `raw`, which this takes.
    pub(crate) fn complete(self, raw: RawValue) {
        unsafe {
            (api().future_complete)(self.0.borrow().raw(), raw);
            (api().release)(raw);
        }
    }
}

/// A Clorus future done with `future`'s outcome, run to its end here.
pub fn run_future<F: std::future::Future>(future: F, convert: dispatch::Convert<F::Output>) -> Owned {
    let mut output = None;
    (executor().block_on)(Box::pin(async {
        output = Some(CatchPanic(future).await);
    }));
    let output = output.expect("block_on runs a task to its end");
    // SAFETY: the runtime returns a new future, owned.
    let done = unsafe { Owned::from_raw((api().future_pending)()) };
    Completion(done.clone()).complete(outcome(output, convert));
    done
}
