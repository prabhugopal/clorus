//! A thunk evaluated at most once at a time, its result cached: the cell
//! behind lazy sequences and `delay`. A second thread waits for the one
//! evaluating the thunk; a thunk that forces its own cell is rejected
//! rather than deadlocking.
//!
//! A cell is one spin lock around its state, held only to read or change
//! it, never while the thunk runs: forcing allocates nothing and makes no
//! system call. A thread that must wait for another's evaluation marks the
//! cell and sleeps on one condition variable shared by all cells; the
//! evaluating thread signals it only when the cell was marked.

use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};

use crate::function::clorus_function_call;
use crate::lock::SpinLock;
use crate::value::{clorus_release, clorus_retain, Value};

enum State {
    /// Not yet evaluated: the thunk, retained.
    Unforced(*mut Value),
    /// Being evaluated by `owner`; `waiting` once another thread waits.
    Forcing { owner: ThreadId, thunk: *mut Value, waiting: bool },
    /// The cached result, retained.
    Realized(*mut Value),
}

/// What to do with a thunk's result.
pub(crate) enum Completion {
    /// Cache this value and return it.
    Cache(*mut Value),
    /// Return this value without caching: the next force runs the thunk again.
    Retry(*mut Value),
}

pub(crate) struct OnceCell {
    state: SpinLock<State>,
}

// The cell's pointers are reference-counted values, shared under its lock.
unsafe impl Send for OnceCell {}
unsafe impl Sync for OnceCell {}

/// Where threads waiting for another's evaluation sleep, for every cell.
static WAITERS: Mutex<()> = Mutex::new(());
static WOKEN: Condvar = Condvar::new();

/// Wake the threads waiting on cells: a cell they wait for has finished.
fn wake_waiters() {
    let _guard = WAITERS.lock().unwrap_or_else(|e| e.into_inner());
    WOKEN.notify_all();
}

impl OnceCell {
    /// A cell for `thunk`, a zero-argument function; the cell retains it.
    pub(crate) unsafe fn new(thunk: *mut Value) -> Self {
        if !thunk.is_null() {
            unsafe { clorus_retain(thunk) };
        }
        Self { state: SpinLock::new(State::Unforced(thunk)) }
    }

    /// Has the thunk's result been cached?
    pub(crate) fn is_realized(&self) -> bool {
        matches!(*self.state.lock(), State::Realized(_))
    }

    /// The cached result, or the thunk's result passed through `complete`.
    /// The caller owns the returned reference. `Err` means the thunk forced
    /// its own cell.
    pub(crate) unsafe fn force(
        &self,
        complete: impl FnOnce(*mut Value) -> Completion,
    ) -> Result<*mut Value, ()> {
        let current_thread = thread::current().id();
        let thunk = loop {
            let mut state = self.state.lock();
            match &mut *state {
                State::Realized(value) => {
                    let value = *value;
                    if !value.is_null() {
                        unsafe { clorus_retain(value) };
                    }
                    return Ok(value);
                }
                State::Unforced(thunk) => {
                    let thunk = *thunk;
                    *state = State::Forcing { owner: current_thread, thunk, waiting: false };
                    break thunk;
                }
                State::Forcing { owner, .. } if *owner == current_thread => return Err(()),
                State::Forcing { waiting, .. } => {
                    *waiting = true;
                    drop(state);
                    // Checked again holding the waiters' lock, which the
                    // evaluating thread takes to signal: the signal cannot
                    // come between the check and the wait.
                    let guard = WAITERS.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*self.state.lock(), State::Forcing { .. }) {
                        drop(WOKEN.wait(guard).unwrap_or_else(|e| e.into_inner()));
                    }
                }
            }
        };

        let result = unsafe { clorus_function_call(thunk, std::ptr::null(), 0) };
        let (outcome, cached) = match complete(result) {
            Completion::Retry(value) => (value, State::Unforced(thunk)),
            Completion::Cache(value) => {
                if !value.is_null() {
                    unsafe { clorus_retain(value) };
                }
                (value, State::Realized(value))
            }
        };
        let realized = matches!(cached, State::Realized(_));
        let previous = std::mem::replace(&mut *self.state.lock(), cached);
        if realized && !thunk.is_null() {
            unsafe { clorus_release(thunk) };
        }
        if matches!(previous, State::Forcing { waiting: true, .. }) {
            wake_waiters();
        }
        Ok(outcome)
    }
}

impl Drop for OnceCell {
    fn drop(&mut self) {
        let held = match *self.state.get_mut() {
            State::Unforced(thunk) | State::Forcing { thunk, .. } => thunk,
            State::Realized(value) => value,
        };
        if !held.is_null() {
            unsafe { clorus_release(held) };
        }
    }
}
