//! A thunk evaluated at most once at a time, its result cached: the cell
//! behind lazy sequences and `delay`. A second thread waits for the one
//! evaluating the thunk; a thunk that forces its own cell is rejected
//! rather than deadlocking.

use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};

use crate::function::clorus_function_call;
use crate::value::{clorus_release, clorus_retain, Value};

#[derive(Debug)]
enum State {
    Unforced,
    Forcing(ThreadId),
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
    thunk: Mutex<*mut Value>,
    state: Mutex<State>,
    realized: Condvar,
}

// The cell's pointers are reference-counted values, shared under its locks.
unsafe impl Send for OnceCell {}
unsafe impl Sync for OnceCell {}

impl OnceCell {
    /// A cell for `thunk`, a zero-argument function; the cell retains it.
    pub(crate) unsafe fn new(thunk: *mut Value) -> Self {
        if !thunk.is_null() {
            clorus_retain(thunk);
        }
        Self { thunk: Mutex::new(thunk), state: Mutex::new(State::Unforced), realized: Condvar::new() }
    }

    /// Has the thunk's result been cached?
    pub(crate) fn is_realized(&self) -> bool {
        matches!(*self.state.lock().unwrap_or_else(|e| e.into_inner()), State::Realized(_))
    }

    /// The cached result, or the thunk's result passed through `complete`.
    /// The caller owns the returned reference. `Err` means the thunk forced
    /// its own cell.
    pub(crate) unsafe fn force(
        &self,
        complete: impl FnOnce(*mut Value) -> Completion,
    ) -> Result<*mut Value, ()> {
        let current_thread = thread::current().id();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match *state {
                State::Unforced => {
                    *state = State::Forcing(current_thread);
                    break;
                }
                State::Realized(value) => {
                    if !value.is_null() {
                        clorus_retain(value);
                    }
                    return Ok(value);
                }
                State::Forcing(owner) if owner == current_thread => return Err(()),
                State::Forcing(_) => {
                    state = self.realized.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        drop(state);

        let thunk = *self.thunk.lock().unwrap_or_else(|e| e.into_inner());
        let result = clorus_function_call(thunk, std::ptr::null(), 0);

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = match complete(result) {
            Completion::Retry(value) => {
                *state = State::Unforced;
                self.realized.notify_all();
                return Ok(value);
            }
            Completion::Cache(value) => value,
        };
        if !result.is_null() {
            clorus_retain(result);
        }
        *state = State::Realized(result);
        self.realized.notify_all();
        drop(state);

        let mut thunk_slot = self.thunk.lock().unwrap_or_else(|e| e.into_inner());
        if !(*thunk_slot).is_null() {
            clorus_release(*thunk_slot);
            *thunk_slot = std::ptr::null_mut();
        }
        Ok(result)
    }
}

impl Drop for OnceCell {
    fn drop(&mut self) {
        let thunk = *self.thunk.get_mut().unwrap_or_else(|e| e.into_inner());
        if !thunk.is_null() {
            clorus_release(thunk);
        }
        if let State::Realized(value) = *self.state.get_mut().unwrap_or_else(|e| e.into_inner()) {
            if !value.is_null() {
                clorus_release(value);
            }
        }
    }
}
