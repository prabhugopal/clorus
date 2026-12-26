/// Go blocks for concurrent execution
///
/// Go blocks execute code asynchronously on the thread pool.
/// They provide lightweight concurrency for channel operations.
///
/// Example:
/// ```clojure
/// (def ch (chan 10))
/// (go (>!! ch 42))
/// (<!! ch)  ; => 42
/// ```
use crate::thread_pool::ThreadPool;
use crate::value::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

/// Global thread pool for go blocks (shared with agents)
static GO_POOL: OnceLock<ThreadPool> = OnceLock::new();
static ACTIVE_COMPILED_GO_LEASES: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct CompiledGoLease;

impl CompiledGoLease {
    pub(crate) fn new() -> Self {
        retain_compiled_go_lease();
        Self
    }
}

impl Drop for CompiledGoLease {
    fn drop(&mut self) {
        release_compiled_go_lease();
    }
}

thread_local! {
    static CURRENT_COMPILED_GO_LEASE: std::cell::RefCell<Option<Arc<CompiledGoLease>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) struct CompiledGoLeaseScope(Option<Arc<CompiledGoLease>>);

impl CompiledGoLeaseScope {
    pub(crate) fn enter(lease: Option<Arc<CompiledGoLease>>) -> Self {
        let previous = CURRENT_COMPILED_GO_LEASE.with(|current| current.replace(lease));
        Self(previous)
    }
}

impl Drop for CompiledGoLeaseScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        CURRENT_COMPILED_GO_LEASE.with(|current| {
            current.replace(previous);
        });
    }
}

pub(crate) fn current_compiled_go_lease() -> Option<Arc<CompiledGoLease>> {
    CURRENT_COMPILED_GO_LEASE.with(|current| current.borrow().clone())
}

/// Number of compiled go lifetime leases that may still execute native code.
pub fn active_compiled_go_leases() -> usize {
    ACTIVE_COMPILED_GO_LEASES.load(Ordering::Acquire)
}

fn retain_compiled_go_lease() {
    ACTIVE_COMPILED_GO_LEASES.fetch_add(1, Ordering::AcqRel);
}

fn release_compiled_go_lease() {
    let previous = ACTIVE_COMPILED_GO_LEASES.fetch_sub(1, Ordering::AcqRel);
    debug_assert!(previous > 0, "compiled go task count underflow");
}

/// Get or create the go block thread pool
fn get_go_pool() -> &'static ThreadPool {
    GO_POOL.get_or_init(|| {
        let size = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        ThreadPool::new(size, "clorus-go")
    })
}

/// Resume a parked `go` continuation on the go scheduler.
///
/// Channel operations must never execute compiled user code while holding (or
/// immediately after releasing) a channel lock: doing so makes wake-up chains
/// recursive and lets a producer unexpectedly run arbitrary consumer code.
/// Dispatching through the existing go pool keeps a parked task lightweight
/// while preserving the normal go execution context on resumption.
pub(crate) fn schedule_parked_resume(task: crate::parking::ParkedTask, value: *mut Value) {
    let value_addr = value as usize;
    get_go_pool().execute(move || unsafe {
        task.resume_now(value_addr as *mut Value);
    });
}

/// Schedule the first state with the same owned snapshot ABI as a resume.
/// Even the code before the first parking operation runs asynchronously.
///
/// # Safety
///
/// `continuation` and `captures` are live values (`continuation` may be null), borrowed:
/// see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_go_start(continuation: *mut Value, captures: *mut Value) -> *mut Value {
    if continuation.is_null() {
        return Value::nil();
    }
    let result = crate::channel::clorus_chan(1);
    {
        let mut task =
            unsafe { crate::parking::ParkedTask::new(
                std::mem::transmute::<
                    *mut Value,
                    unsafe extern "C" fn(*mut Value, *mut Value, *mut Value) -> *mut Value,
                >(continuation),
                captures,
                result,
            ) };
        task.retain_compiled_code();
        unsafe { task.resume(Value::nil()) };
    }
    result
}

/// Finish a go result once. Nil represents completion without a message;
/// non-nil values (including runtime exception wrappers) are retained by the
/// result channel. Closing makes every later take terminate as well.
pub(crate) fn complete_go(result: *mut Value, value: *mut Value) {
    unsafe {
        if result.is_null() || crate::value::tag_of(result) != crate::value::ValueTag::Channel {
            return;
        }
        let channel = &*((*result).as_ptr() as *mut crate::channel::ClorusChannel);
        if !value.is_null() && crate::value::tag_of(value) != crate::value::ValueTag::Nil {
            channel.put(value);
        }
        channel.close();
    }
}

/// Execute a function in a go block with captured variables
///
/// The function is executed asynchronously with access to captured variables.
///
/// # Arguments
/// * `func_ptr` - Function to execute (signature: fn(*mut Value) -> *mut Value)
/// * `captures` - Vector of captured variable values
///
/// # Returns
/// Channel that will contain the result when execution completes
///
/// # Safety
///
/// `func_ptr` and `captures` are live values (`func_ptr` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_go(func_ptr: *mut Value, captures: *mut Value) -> *mut Value {
    if func_ptr.is_null() {
        return Value::nil();
    }

    // Create result channel (buffered with capacity 1)
    let result_chan = crate::channel::clorus_chan(1);

    // Get the thread pool
    let pool = get_go_pool();

    // Convert pointers to usize for thread safety
    let func_addr = func_ptr as usize;
    let captures_addr = if captures.is_null() {
        0
    } else {
        captures as usize
    };
    let result_chan_addr = result_chan as usize;

    // Retain captures and result channel
    if !captures.is_null() {
        unsafe {
            crate::value::header_of(captures).retain();
        }
    }
    unsafe {
        crate::value::header_of(result_chan).retain();
    }

    // Execute in pool
    pool.execute(move || {
        {
            // Convert back to pointers
            let func_ptr = func_addr as *mut Value;
            let captures_ptr = if captures_addr == 0 {
                std::ptr::null_mut()
            } else {
                captures_addr as *mut Value
            };
            let result_chan_ptr = result_chan_addr as *mut Value;

            // Transmute to function that takes captures and returns *mut Value
            type GoFunc = unsafe extern "C" fn(*mut Value) -> *mut Value;
            let func: GoFunc = unsafe { std::mem::transmute(func_ptr) };

            // Execute the function with captures
            let result = unsafe { func(captures_ptr) };

            // Host-facing nonparking callbacks share the completion contract.
            complete_go(result_chan_ptr, result);

            // Release captures and channel
            if !captures_ptr.is_null() {
                unsafe { crate::value::clorus_release(captures_ptr) };
            }
            unsafe { crate::value::clorus_release(result_chan_ptr) };
        }
    });

    // Return channel immediately (async execution continues)
    result_chan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{clorus_release, clorus_retain, ValueTag};

    unsafe fn result_channel(value: *mut Value) -> &'static crate::channel::ClorusChannel {
        unsafe { &*((*value).as_ptr() as *mut crate::channel::ClorusChannel) }
    }

    #[test]
    fn state_machine_completion_owns_returned_capture_and_closes() {
        unsafe extern "C" fn complete(
            captures: *mut Value,
            _value: *mut Value,
            _result: *mut Value,
        ) -> *mut Value {
            unsafe { clorus_retain(captures) };
            captures
        }
        {
            let capture = Value::long(73);
            let result = unsafe { clorus_go_start(complete as *mut Value, capture) };
            unsafe { clorus_release(capture) };
            let value = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::long_of(value), 73); }
            unsafe { clorus_release(value) };
            let after = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::tag_of(after), ValueTag::Nil); }
            unsafe { assert!(result_channel(result).is_closed()); }
            unsafe { clorus_release(after) };
            unsafe { clorus_release(result) };
        }
    }

    #[test]
    fn state_machine_nil_completion_closes_without_a_message() {
        unsafe extern "C" fn complete(
            _captures: *mut Value,
            _value: *mut Value,
            _result: *mut Value,
        ) -> *mut Value {
            Value::nil()
        }
        unsafe {
            let result = clorus_go_start(complete as *mut Value, std::ptr::null_mut());
            let value = result_channel(result).take_timeout(5_000);
            assert_eq!(crate::value::tag_of(value), ValueTag::Nil);
            assert!(result_channel(result).is_closed());
            clorus_release(value);
            clorus_release(result);
        }
    }

    #[test]
    fn state_machine_exception_completion_is_delivered_then_closed() {
        unsafe extern "C" fn fail(
            _captures: *mut Value,
            _value: *mut Value,
            _result: *mut Value,
        ) -> *mut Value {
            crate::error::raise(crate::error::Kind::IllegalState, "go failed")
        }
        {
            let result = unsafe { clorus_go_start(fail as *mut Value, std::ptr::null_mut()) };
            let error = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::tag_of(error), ValueTag::Exception); }
            unsafe { clorus_release(error) };
            let after = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::tag_of(after), ValueTag::Nil); }
            unsafe { assert!(result_channel(result).is_closed()); }
            unsafe { clorus_release(after) };
            unsafe { clorus_release(result) };
        }
    }

    #[test]
    fn state_machine_completion_can_return_the_resumed_value() {
        unsafe extern "C" fn complete(
            _captures: *mut Value,
            value: *mut Value,
            _result: *mut Value,
        ) -> *mut Value {
            unsafe { clorus_retain(value) };
            value
        }
        {
            let result = crate::channel::clorus_chan(1);
            let task = unsafe { crate::parking::ParkedTask::new(complete, std::ptr::null_mut(), result) };
            unsafe { task.resume(Value::long(91)) };
            let value = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::long_of(value), 91); }
            unsafe { clorus_release(value) };
            let after = unsafe { result_channel(result) }.take_timeout(5_000);
            unsafe { assert_eq!(crate::value::tag_of(after), ValueTag::Nil); }
            unsafe { assert!(result_channel(result).is_closed()); }
            unsafe { clorus_release(after) };
            unsafe { clorus_release(result) };
        }
    }

    #[test]
    fn null_continuation_return_does_not_complete_the_result() {
        unsafe extern "C" fn suspended(
            _captures: *mut Value,
            _value: *mut Value,
            _result: *mut Value,
        ) -> *mut Value {
            std::ptr::null_mut()
        }
        unsafe {
            let result = crate::channel::clorus_chan(1);
            let task = crate::parking::ParkedTask::new(suspended, std::ptr::null_mut(), result);
            task.resume_now(Value::nil());
            assert!(!result_channel(result).is_closed());
            assert!(result_channel(result).try_take().is_none());
            result_channel(result).close();
            clorus_release(result);
        }
    }

    #[test]
    fn test_go_execution() {
        // Create a test function that returns a value
        extern "C" fn test_func(_captures: *mut Value) -> *mut Value {
            Value::double(42.0)
        }

        // Execute in go block
        let result_chan = unsafe { clorus_go(test_func as *mut Value, std::ptr::null_mut()) };

        // Should return a channel immediately
        unsafe {
            assert_eq!(
                crate::value::header_of(result_chan).tag(),
                crate::value::ValueTag::Channel
            );
        }

        // Take from channel to get result
        let result = unsafe { crate::channel::clorus_chan_take(result_chan) };

        let num = unsafe { crate::value::clorus_value_as_double(result) };
        assert_eq!(num, 42.0);

        // Clean up
        unsafe { crate::value::clorus_release(result) };
        unsafe { crate::value::clorus_release(result_chan) };
    }

    #[test]
    fn test_go_multiple() {
        // Execute multiple go blocks
        extern "C" fn test_func(_captures: *mut Value) -> *mut Value {
            Value::double(1.0)
        }

        let mut channels = Vec::new();
        for _ in 0..10 {
            let result_chan = unsafe { clorus_go(test_func as *mut Value, std::ptr::null_mut()) };
            channels.push(result_chan);
        }

        // Collect all results
        for chan in channels {
            let result = unsafe { crate::channel::clorus_chan_take(chan) };
            unsafe { crate::value::clorus_release(result) };
            unsafe { crate::value::clorus_release(chan) };
        }
    }
}
