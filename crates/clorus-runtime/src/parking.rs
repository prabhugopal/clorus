//! Ownership-safe representation of a parked `go` continuation.
//!
//! The compiler will emit continuations with this ABI.  A parked task owns its
//! captures and result channel until a channel resumes it; the resumed value is
//! owned for the duration of the continuation call.


use crate::value::{clorus_release, Value};
use std::sync::Arc;

/// Arguments are borrowed for the duration of the call. Return null after
/// registering the next suspension, or an OWNED Value to finish the task.
/// A non-null nil Value completes without publishing a channel message.
pub type Continuation = unsafe extern "C" fn(*mut Value, *mut Value, *mut Value) -> *mut Value;

pub struct ParkedTask {
    continuation: Continuation,
    captures: *mut Value,
    result_channel: *mut Value,
    compiled_code_lease: Option<Arc<crate::go_block::CompiledGoLease>>,
}

unsafe impl Send for ParkedTask {}

impl ParkedTask {
    /// Retains the values that must outlive the suspended compiled frame.
    pub(crate) unsafe fn new(
        continuation: Continuation,
        captures: *mut Value,
        result_channel: *mut Value,
    ) -> Self {
        if !captures.is_null() {
            (unsafe { crate::value::header_of(captures) }).retain();
        }
        if !result_channel.is_null() {
            (unsafe { crate::value::header_of(result_channel) }).retain();
        }
        Self {
            continuation,
            captures,
            result_channel,
            compiled_code_lease: crate::go_block::current_compiled_go_lease(),
        }
    }

    pub(crate) fn retain_compiled_code(&mut self) {
        if self.compiled_code_lease.is_none() {
            self.compiled_code_lease = Some(Arc::new(crate::go_block::CompiledGoLease::new()));
        }
    }

    /// Resume exactly once on the go scheduler. The caller transfers ownership
    /// of `value`; it is released after the compiled continuation has consumed
    /// it. Scheduling rather than invoking inline prevents channel wakeups
    /// from recursively running arbitrary compiled code.
    pub(crate) unsafe fn resume(self, value: *mut Value) {
        crate::go_block::schedule_parked_resume(self, value);
    }

    /// Execute a scheduled resume. This is deliberately crate-private: only
    /// the go scheduler may invoke compiled continuations.
    pub(crate) unsafe fn resume_now(self, value: *mut Value) {
        let completed = {
            let _lease_scope = crate::go_block::CompiledGoLeaseScope::enter(
                self.compiled_code_lease.clone(),
            );
            unsafe { (self.continuation)(self.captures, value, self.result_channel) }
        };
        if !value.is_null() {
            unsafe { clorus_release(value) };
        }
        if !completed.is_null() {
            // No generated instructions execute after publication. A caller
            // awaiting the result can now proceed without racing the native
            // continuation's own cleanup or return into JIT code.
            crate::go_block::complete_go(self.result_channel, completed);
            unsafe { clorus_release(completed) };
        }
    }
}

impl Drop for ParkedTask {
    fn drop(&mut self) {
        if !self.captures.is_null() {
            unsafe { clorus_release(self.captures) };
        }
        if !self.result_channel.is_null() {
            unsafe { clorus_release(self.result_channel) };
        }
    }
}
