/// CSP-style Channels for Clorus
///
/// Channels provide message passing between threads/go-blocks.
/// Inspired by Go channels and Clojure's core.async.
///
/// Example:
/// ```clojure
/// (def ch (chan 10))
/// (>!! ch 42)      ; Put (blocks if full)
/// (println (<!! ch))  ; Take (blocks if empty)
/// (close! ch)
/// ```

use crate::value::{Value, ValueTag};
use crate::parking::ParkedTask;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Condvar, OnceLock};
use std::time::Duration;

mod selection;
use selection::{Claimed, Waiter};

/// Channel ID type
pub type ChannelId = u64;

/// Mutable channel state guarded by one lock so a close, a buffered value, and
/// the rendezvous waiter count are observed atomically by putters and takers.
/// Keeping those facts under separate locks makes it possible to lose the
/// handoff that an unbuffered channel depends on.
struct ChannelState {
    buffer: VecDeque<*mut Value>,
    closed: bool,
    /// Number of blocking takes waiting for a value on a rendezvous channel.
    waiting_takers: usize,
    parked_takers: VecDeque<Waiter>,
    parked_putters: VecDeque<ParkedPut>,
}

/// A parked put owns both the continuation and the value retained for the
/// channel. Claiming the task and taking the value transfer them exactly once
/// to a handoff/close path.
struct ParkedPut {
    task: Waiter,
    value: Option<*mut Value>,
}

impl ParkedPut {
    fn take_value(&mut self) -> *mut Value {
        self.value.take().expect("parked put value already consumed")
    }
}

impl Drop for ParkedPut {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            crate::value::clorus_release(value)
        }
    }
}

/// A CSP-style channel
pub struct ClorusChannel {
    /// Buffer, close state, and rendezvous waiter count.
    state: Arc<Mutex<ChannelState>>,

    /// Maximum capacity (None = unbounded)
    capacity: Option<usize>,

    /// Condition variable for "not full" (signals putters)
    not_full: Arc<Condvar>,

    /// Condition variable for "not empty" (signals takers)
    not_empty: Arc<Condvar>,

    /// Channel ID
    id: ChannelId,
}

use std::sync::atomic::{AtomicU64, Ordering};
static CHANNEL_COUNTER: AtomicU64 = AtomicU64::new(0);

fn alts_wait_state() -> &'static (Mutex<u64>, Condvar) {
    static STATE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();
    STATE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

fn notify_alts_waiters() {
    let (lock, condvar) = alts_wait_state();
    let mut generation = lock.lock().unwrap();
    *generation = generation.wrapping_add(1);
    condvar.notify_all();
}

fn current_alts_generation() -> u64 {
    let (lock, _) = alts_wait_state();
    *lock.lock().unwrap()
}

fn wait_for_alts_activity(last_seen: u64) -> u64 {
    let (lock, condvar) = alts_wait_state();
    let mut generation = lock.lock().unwrap();
    while *generation == last_seen {
        generation = condvar.wait(generation).unwrap();
    }
    *generation
}

impl ClorusChannel {
    /// Create a new channel with optional capacity
    ///
    /// - capacity = None: unbounded channel
    /// - capacity = Some(0): rendezvous channel (synchronous)
    /// - capacity = Some(n): buffered channel
    pub fn new(capacity: Option<usize>) -> Self {
        let id = CHANNEL_COUNTER.fetch_add(1, Ordering::SeqCst);

        ClorusChannel {
            state: Arc::new(Mutex::new(ChannelState {
                buffer: VecDeque::new(),
                closed: false,
                waiting_takers: 0,
                parked_takers: VecDeque::new(),
                parked_putters: VecDeque::new(),
            })),
            capacity,
            not_full: Arc::new(Condvar::new()),
            not_empty: Arc::new(Condvar::new()),
            id,
        }
    }

    /// Put a value into the channel (blocking)
    ///
    /// Returns true if successful, false if channel closed
    pub fn put(&self, value: *mut Value) -> bool {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.closed {
                return false;
            }
            if let Some(task) = Self::claim_one_parked_take(&mut state) {
                unsafe { (*value).header().retain(); }
                drop(state);
                unsafe { task.resume(value); }
                return true;
            }
            if self.can_accept_value(&state) { break; }
            state = self.not_full.wait(state).unwrap();
        }

        // Retain the value for storage in channel
        unsafe {
            (*value).header().retain();
        }

        // Put value in buffer
        state.buffer.push_back(value);

        // Notify waiting takers
        self.not_empty.notify_one();
        notify_alts_waiters();

        true
    }

    /// Put a value with timeout (milliseconds)
    ///
    /// Returns true if successful, false if timeout or closed
    pub fn put_timeout(&self, value: *mut Value, timeout_ms: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        let timeout = Duration::from_millis(timeout_ms);

        let start = std::time::Instant::now();
        loop {
            if state.closed {
                return false;
            }
            if let Some(task) = Self::claim_one_parked_take(&mut state) {
                unsafe { (*value).header().retain(); }
                drop(state);
                unsafe { task.resume(value); }
                return true;
            }
            if self.can_accept_value(&state) { break; }

            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return false; // Timeout
            }

            let remaining = timeout - elapsed;
            let result = self.not_full.wait_timeout(state, remaining).unwrap();
            state = result.0;

            if result.1.timed_out() {
                return false;
            }
        }

        // Retain the value
        unsafe {
            (*value).header().retain();
        }

        state.buffer.push_back(value);
        self.not_empty.notify_one();
        notify_alts_waiters();

        true
    }

    /// Take a value from the channel (blocking)
    ///
    /// Returns the value, or nil if channel closed and empty
    pub fn take(&self) -> *mut Value {
        let mut state = self.state.lock().unwrap();
        let mut registered_rendezvous_take = false;

        loop {
            if let Some(value) = state.buffer.pop_front() {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                let put_task = self.admit_one_parked_put(&mut state);
                let value = self.transfer_taken_value(value);
                drop(state);
                if let Some(task) = put_task {
                    unsafe { task.resume(Value::boolean(true)); }
                }
                return value;
            }

            // A parked put is already holding an owned value for this
            // channel. A later taker must rendezvous with it directly,
            // including on an unbuffered channel where there is no buffer in
            // which to admit the value.
            if let Some((task, value)) = self.take_one_parked_put(&mut state) {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                drop(state);
                unsafe { task.resume(Value::boolean(true)); }
                notify_alts_waiters();
                return value;
            }

            if state.closed {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                return Value::nil();
            }

            if self.capacity == Some(0) && !registered_rendezvous_take {
                registered_rendezvous_take = true;
                state.waiting_takers += 1;
                self.not_full.notify_one();
                notify_alts_waiters();
            }

            state = self.not_empty.wait(state).unwrap();
        }
    }

    /// Take a value with timeout (milliseconds)
    ///
    /// Returns the value, or nil if timeout/closed
    pub fn take_timeout(&self, timeout_ms: u64) -> *mut Value {
        let mut state = self.state.lock().unwrap();
        let timeout = Duration::from_millis(timeout_ms);
        let mut registered_rendezvous_take = false;
        let start = std::time::Instant::now();
        loop {
            if let Some(value) = state.buffer.pop_front() {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                let put_task = self.admit_one_parked_put(&mut state);
                let value = self.transfer_taken_value(value);
                drop(state);
                if let Some(task) = put_task {
                    unsafe { task.resume(Value::boolean(true)); }
                }
                return value;
            }

            if let Some((task, value)) = self.take_one_parked_put(&mut state) {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                drop(state);
                unsafe { task.resume(Value::boolean(true)); }
                notify_alts_waiters();
                return value;
            }

            if state.closed {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                return Value::nil();
            }

            let elapsed = start.elapsed();
            if elapsed >= timeout {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                return Value::nil(); // Timeout
            }

            if self.capacity == Some(0) && !registered_rendezvous_take {
                registered_rendezvous_take = true;
                state.waiting_takers += 1;
                self.not_full.notify_one();
                notify_alts_waiters();
            }

            let remaining = timeout - elapsed;
            let result = self.not_empty.wait_timeout(state, remaining).unwrap();
            state = result.0;

            if result.1.timed_out() {
                if registered_rendezvous_take {
                    state.waiting_takers -= 1;
                }
                return Value::nil();
            }
        }
    }

    /// Close the channel
    ///
    /// No more puts allowed, but remaining values can be taken
    pub fn close(&self) {
        let (parked_takers, parked_putters) = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            (
                std::mem::take(&mut state.parked_takers),
                std::mem::take(&mut state.parked_putters),
            )
        };

        // Wake all waiting threads
        self.not_full.notify_all();
        self.not_empty.notify_all();
        notify_alts_waiters();

        for mut waiter in parked_takers {
            if let Some(task) = waiter.claim() {
                unsafe { task.resume(Value::nil()); }
            }
        }
        for mut parked in parked_putters {
            if let Some(task) = parked.task.claim() {
                unsafe { task.resume(Value::boolean(false)); }
            }
            // Dropping a rejected put releases its retained value.
        }
    }

    /// Check if channel is closed
    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    /// Whether a value can be placed in the buffer itself.
    fn can_buffer_value(&self, state: &ChannelState) -> bool {
        match self.capacity {
            Some(0) => false,
            Some(capacity) => state.buffer.len() < capacity,
            None => true,
        }
    }

    /// Whether a put can complete now. An unbuffered channel accepts exactly
    /// one value only after a blocking taker has registered its handoff.
    fn can_accept_value(&self, state: &ChannelState) -> bool {
        match self.capacity {
            Some(0) => state.buffer.is_empty() && state.waiting_takers > 0,
            _ => self.can_buffer_value(state),
        }
    }

    fn transfer_taken_value(&self, value: *mut Value) -> *mut Value {
        crate::value::clorus_retain(value);
        crate::value::clorus_release(value);
        self.not_full.notify_one();
        notify_alts_waiters();
        value
    }

    fn admit_one_parked_put(&self, state: &mut ChannelState) -> Option<Claimed> {
        // A queued put can only be admitted into actual buffer capacity. It
        // must not consume the presence of a parked taker here: that would
        // put a value into a zero-capacity channel instead of rendezvousing.
        if !self.can_buffer_value(state) {
            return None;
        }
        let (task, value) = self.take_one_parked_put(state)?;
        state.buffer.push_back(value);
        self.not_empty.notify_one();
        Some(task)
    }

    fn take_one_parked_put(&self, state: &mut ChannelState) -> Option<(Claimed, *mut Value)> {
        while let Some(mut parked) = state.parked_putters.pop_front() {
            if let Some(task) = parked.task.claim() {
                return Some((task, parked.take_value()));
            }
        }
        None
    }

    fn claim_one_parked_take(state: &mut ChannelState) -> Option<Claimed> {
        while let Some(mut waiter) = state.parked_takers.pop_front() {
            if let Some(task) = waiter.claim() { return Some(task); }
        }
        None
    }

    /// Get channel ID
    pub fn id(&self) -> ChannelId {
        self.id
    }

    /// Try to take a value without blocking
    ///
    /// Returns Some(value) if available, None if empty
    pub fn try_take(&self) -> Option<*mut Value> {
        let mut state = self.state.lock().unwrap();

        if let Some(value) = state.buffer.pop_front() {
            let put_task = self.admit_one_parked_put(&mut state);
            let value = self.transfer_taken_value(value);
            drop(state);
            if let Some(task) = put_task {
                unsafe { task.resume(Value::boolean(true)); }
            }
            Some(value)
        } else if let Some((task, value)) = self.take_one_parked_put(&mut state) {
            drop(state);
            unsafe { task.resume(Value::boolean(true)); }
            notify_alts_waiters();
            Some(value)
        } else if state.closed {
            // Closed and empty
            Some(Value::nil())
        } else {
            None
        }
    }

    /// Register a continuation for a non-blocking take. The task is either
    /// resumed with an owned value now or retained by the channel until put or
    /// close can resume it. No worker thread waits in either case.
    pub fn park_take(&self, task: ParkedTask) {
        self.park_take_waiter(task.into());
    }

    fn park_take_waiter(&self, mut waiter: Waiter) {
        let mut state = self.state.lock().unwrap();
        if !waiter.is_active() { return; }
        if !state.buffer.is_empty() {
            // Commit before consuming: a selection may have won elsewhere.
            let Some(task) = waiter.claim() else { return; };
            let value = state.buffer.pop_front().unwrap();
            let put_task = self.admit_one_parked_put(&mut state);
            self.not_full.notify_one();
            drop(state);
            unsafe { task.resume(value); }
            if let Some(task) = put_task { unsafe { task.resume(Value::boolean(true)); } }
            return;
        }
        let mut i = 0;
        while i < state.parked_putters.len() {
            if !state.parked_putters[i].task.is_active() {
                state.parked_putters.remove(i);
                continue;
            }
            if let Some((take_task, put_task)) = Waiter::claim_pair(&mut waiter, &mut state.parked_putters[i].task) {
                let value = state.parked_putters.remove(i).unwrap().take_value();
                drop(state);
                unsafe {
                    take_task.resume(value);
                    put_task.resume(Value::boolean(true));
                }
                notify_alts_waiters();
                return;
            }
            if !waiter.is_active() { return; }
            i += 1;
        }
        if state.closed {
            let task = waiter.claim();
            drop(state);
            if let Some(task) = task { unsafe { task.resume(Value::nil()); } }
        } else {
            state.parked_takers.push_back(waiter);
            // A producer may already be asleep on a rendezvous channel.
            // Publishing a receiver and waking the producer share the mutex.
            self.not_full.notify_one();
            notify_alts_waiters();
        }
    }

    /// Register a non-blocking put. The caller lends `value`; a queued put
    /// retains it until a taker or close resolves the operation.
    pub fn park_put(&self, task: ParkedTask, value: *mut Value) {
        self.park_put_waiter(task.into(), value);
    }

    fn park_put_waiter(&self, mut waiter: Waiter, value: *mut Value) {
        let mut state = self.state.lock().unwrap();
        if !waiter.is_active() { return; }
        if state.closed {
            let task = waiter.claim();
            drop(state);
            if let Some(task) = task { unsafe { task.resume(Value::boolean(false)); } }
            return;
        }
        let mut i = 0;
        while i < state.parked_takers.len() {
            if !state.parked_takers[i].is_active() {
                state.parked_takers.remove(i);
                continue;
            }
            if let Some((put_task, take_task)) = Waiter::claim_pair(&mut waiter, &mut state.parked_takers[i]) {
                state.parked_takers.remove(i);
                unsafe { (*value).header().retain(); }
                drop(state);
                unsafe {
                    take_task.resume(value);
                    put_task.resume(Value::boolean(true));
                }
                notify_alts_waiters();
                return;
            }
            if !waiter.is_active() { return; }
            i += 1;
        }
        if self.can_accept_value(&state) {
            let Some(task) = waiter.claim() else { return; };
            unsafe { (*value).header().retain(); }
            state.buffer.push_back(value);
            self.not_empty.notify_one();
            drop(state);
            unsafe { task.resume(Value::boolean(true)); }
        } else {
            unsafe { (*value).header().retain(); }
            state.parked_putters.push_back(ParkedPut { task: waiter, value: Some(value) });
            drop(state);
        }
        notify_alts_waiters();
    }

}

impl Drop for ClorusChannel {
    fn drop(&mut self) {
        // Release all values in buffer
        let state = self.state.lock().unwrap();
        for value in state.buffer.iter() {
            crate::value::clorus_release(*value);
        }
    }

}

// ============================================================================
// FFI Functions
// ============================================================================

/// Create a new channel
///
/// (chan) => unbounded channel
/// (chan n) => buffered channel with capacity n
#[no_mangle]
pub extern "C" fn clorus_chan(capacity: i64) -> *mut Value {
    let cap = if capacity < 0 {
        None // Unbounded
    } else if capacity == 0 {
        Some(0) // Rendezvous (synchronous)
    } else {
        Some(capacity as usize)
    };

    let chan = Box::new(ClorusChannel::new(cap));
    Value::from_ptr(ValueTag::Channel, Box::into_raw(chan) as *mut u8)
}

/// Put a value into a channel (blocking)
///
/// (>!! chan value) => true or false
#[no_mangle]
pub extern "C" fn clorus_chan_put(chan_val: *mut Value, value: *mut Value) -> *mut Value {
    if chan_val.is_null() || value.is_null() {
        return Value::boolean(false);
    }

    unsafe {
        if (*chan_val).header().tag() != ValueTag::Channel {
            return Value::boolean(false);
        }

        let chan_ptr = (*chan_val).as_ptr() as *mut ClorusChannel;
        let result = (*chan_ptr).put(value);

        Value::boolean(result)
    }
}

/// Put `value` into a channel only if it has room now, as Java's
/// `BlockingQueue.offer`: true if it was put. Borrows both.
#[no_mangle]
pub extern "C" fn clorus_chan_offer(chan_val: *mut Value, value: *mut Value) -> *mut Value {
    unsafe {
        if chan_val.is_null() || (*chan_val).tag() != ValueTag::Channel {
            return crate::error::cast(chan_val, "java.util.concurrent.BlockingQueue");
        }
        let chan = &*((*chan_val).as_ptr() as *const ClorusChannel);
        Value::boolean(!value.is_null() && chan.put_timeout(value, 0))
    }
}

/// Take a value from a channel (blocking)
///
/// (<!! chan) => value or nil
#[no_mangle]
pub extern "C" fn clorus_chan_take(chan_val: *mut Value) -> *mut Value {
    if chan_val.is_null() {
        return Value::nil();
    }

    unsafe {
        if (*chan_val).header().tag() != ValueTag::Channel {
            return Value::nil();
        }

        let chan_ptr = (*chan_val).as_ptr() as *mut ClorusChannel;
        (*chan_ptr).take()
    }
}

unsafe fn parked_task_from_ffi(
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> Option<ParkedTask> {
    if continuation.is_null() {
        return None;
    }
    let continuation = std::mem::transmute(continuation);
    Some(ParkedTask::new(continuation, captures, result_channel))
}

/// Register a compiled continuation for a parking take. `continuation` uses
/// `ParkedTask`'s `(captures, resumed-value, result-channel)` ABI.
#[no_mangle]
pub extern "C" fn clorus_chan_park_take(
    chan_val: *mut Value,
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> *mut Value {
    unsafe {
        if chan_val.is_null() || (*chan_val).header().tag() != ValueTag::Channel {
            if let Some(task) = parked_task_from_ffi(continuation, captures, result_channel) {
                task.resume(Value::nil());
            }
            return Value::nil();
        }
        let channel = (*chan_val).as_ptr() as *mut ClorusChannel;
        if let Some(task) = parked_task_from_ffi(continuation, captures, result_channel) {
            (*channel).park_take(task);
        }
        Value::nil()
    }
}

/// Register a compiled continuation for a parking put.
#[no_mangle]
pub extern "C" fn clorus_chan_park_put(
    chan_val: *mut Value,
    value: *mut Value,
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> *mut Value {
    unsafe {
        let task = parked_task_from_ffi(continuation, captures, result_channel);
        if chan_val.is_null() || value.is_null() || (*chan_val).header().tag() != ValueTag::Channel {
            if let Some(task) = task { task.resume(Value::boolean(false)); }
            return Value::nil();
        }
        let channel = (*chan_val).as_ptr() as *mut ClorusChannel;
        if let Some(task) = task { (*channel).park_put(task, value); }
        Value::nil()
    }
}

/// Native parking select. A choice is either a channel take or [channel value]
/// put. All alternatives share one continuation and at most one can commit.
#[no_mangle]
pub extern "C" fn clorus_chan_park_alts(
    ports: *mut Value,
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> *mut Value {
    unsafe {
        if let Some(task) = parked_task_from_ffi(continuation, captures, result_channel) {
            selection::register(ports, task);
        }
    }
    Value::nil()
}

/// Close a channel
///
/// (close! chan) => nil
#[no_mangle]
pub extern "C" fn clorus_chan_close(chan_val: *mut Value) -> *mut Value {
    if chan_val.is_null() {
        return Value::nil();
    }

    unsafe {
        if (*chan_val).header().tag() == ValueTag::Channel {
            let chan_ptr = (*chan_val).as_ptr() as *mut ClorusChannel;
            (*chan_ptr).close();
        }

        Value::nil()
    }
}

/// Select from multiple channels (alts!!)
///
/// Takes a vector of channels and returns [value channel] from first available
/// (alts!! [ch1 ch2 ch3]) => [value source-channel]
#[no_mangle]
pub extern "C" fn clorus_alts(channels_vec: *mut Value) -> *mut Value {
    if channels_vec.is_null() {
        return Value::nil();
    }

    unsafe {
        if (*channels_vec).header().tag() != ValueTag::Vector {
            return Value::nil();
        }
        let count = crate::vector::clorus_vector_count(channels_vec);
        if count == 0 {
            return Value::nil();
        }

        // Wait until one channel produces a value or all channels close.
        let mut generation = current_alts_generation();
        loop {
            let mut all_closed = true;

            for i in 0..count {
                let chan_val = crate::vector::clorus_vector_nth(channels_vec, i);

                if chan_val.is_null() || (*chan_val).header().tag() != ValueTag::Channel {
                    if !chan_val.is_null() {
                        crate::value::clorus_release(chan_val);
                    }
                    continue;
                }

                let chan_ptr = (*chan_val).as_ptr() as *mut ClorusChannel;

                if let Some(value) = (*chan_ptr).try_take() {
                    let empty = crate::vector::clorus_vector_empty();
                    let with_value = crate::vector::clorus_vector_conj(empty, value);
                    let result = crate::vector::clorus_vector_conj(with_value, chan_val);
                    crate::value::clorus_release(empty);
                    crate::value::clorus_release(with_value);
                    crate::value::clorus_release(value);
                    crate::value::clorus_release(chan_val);
                    return result;
                }

                if !(*chan_ptr).is_closed() {
                    all_closed = false;
                }
                crate::value::clorus_release(chan_val);
            }

            if all_closed {
                return Value::nil();
            }

            generation = wait_for_alts_activity(generation);
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Instant;

    static PARKED_VALUE: AtomicI64 = AtomicI64::new(-1);
    static PARKED_PUT_RESULT: AtomicI64 = AtomicI64::new(-1);
    static PARKED_RESUME_COUNT: AtomicUsize = AtomicUsize::new(0);
    // The callback probes below intentionally share static atomics because a
    // C-ABI continuation cannot borrow test-local Rust state. Serialize just
    // these probes so Rust's parallel test runner cannot cross-deliver one
    // continuation's observation into another test.
    static PARKING_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn wait_for_atomic(value: &AtomicI64, expected: i64) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while value.load(Ordering::SeqCst) != expected {
            assert!(Instant::now() < deadline, "parked continuation was not resumed");
            thread::yield_now();
        }
    }

    fn wait_for_count(expected: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while PARKED_RESUME_COUNT.load(Ordering::SeqCst) != expected {
            assert!(
                Instant::now() < deadline,
                "not every parked continuation was resumed"
            );
            thread::yield_now();
        }
    }

    unsafe extern "C" fn record_parked_value(
        _captures: *mut Value,
        value: *mut Value,
        _result_channel: *mut Value,
    ) -> *mut Value {
        PARKED_VALUE.store((*value).as_long(), Ordering::SeqCst);
        Value::nil()
    }

    unsafe extern "C" fn record_parked_put(
        _captures: *mut Value,
        value: *mut Value,
        _result_channel: *mut Value,
    ) -> *mut Value {
        PARKED_PUT_RESULT.store(if (*value).as_bool() { 1 } else { 0 }, Ordering::SeqCst);
        Value::nil()
    }

    unsafe extern "C" fn count_parked_resume(
        _captures: *mut Value,
        _value: *mut Value,
        _result_channel: *mut Value,
    ) -> *mut Value {
        PARKED_RESUME_COUNT.fetch_add(1, Ordering::SeqCst);
        Value::nil()
    }

    #[test]
    fn test_channel_create() {
        unsafe {
            let chan = clorus_chan(10);
            assert!(!chan.is_null());
            assert_eq!((*chan).header().tag(), ValueTag::Channel);
            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_channel_put_take() {
        unsafe {
            let chan = clorus_chan(10);

            // Put a value
            let val = Value::double(42.0);
            let put_result = clorus_chan_put(chan, val);
            assert_eq!((*put_result).as_bool(), true);

            // Take the value
            let taken = clorus_chan_take(chan);
            assert_eq!((*taken).as_double(), 42.0);

            crate::value::clorus_release(put_result);
            crate::value::clorus_release(taken);
            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_channel_close() {
        unsafe {
            let chan = clorus_chan(10);

            // Close channel
            clorus_chan_close(chan);

            // Put should fail
            let val = Value::double(42.0);
            let put_result = clorus_chan_put(chan, val);
            assert_eq!((*put_result).as_bool(), false);

            // Take should return nil
            let taken = clorus_chan_take(chan);
            assert_eq!((*taken).header().tag(), ValueTag::Nil);

            crate::value::clorus_release(put_result);
            crate::value::clorus_release(taken);
            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_channel_concurrent() {
        unsafe {
            let chan = clorus_chan(5);

            // Convert to usize for thread safety (raw pointers don't implement Send)
            let chan_addr = chan as usize;

            // Spawn producer
            let producer = thread::spawn(move || {
                let chan_clone = chan_addr as *mut Value;
                for i in 0..10 {
                    let val = Value::double(i as f64);
                    clorus_chan_put(chan_clone, val);
                }
            });

            // Consumer
            let mut sum = 0.0;
            for _ in 0..10 {
                let val = clorus_chan_take(chan);
                sum += (*val).as_double();
                crate::value::clorus_release(val);
            }

            producer.join().unwrap();

            assert_eq!(sum, 45.0); // 0+1+2+...+9 = 45

            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_rendezvous_channel_handoffs_only_to_waiting_taker() {
        unsafe {
            let chan = clorus_chan(0);
            crate::value::clorus_retain(chan);
            let chan_addr = chan as usize;
            let (started_tx, started_rx) = mpsc::channel();
            let (finished_tx, finished_rx) = mpsc::channel();

            let producer = thread::spawn(move || {
                let chan = chan_addr as *mut Value;
                started_tx.send(()).unwrap();
                let value = Value::long(42);
                let result = clorus_chan_put(chan, value);
                assert!((*result).as_bool());
                crate::value::clorus_release(result);
                crate::value::clorus_release(value);
                crate::value::clorus_release(chan);
                finished_tx.send(()).unwrap();
            });

            started_rx.recv().unwrap();
            assert!(finished_rx
                .recv_timeout(Duration::from_millis(25))
                .is_err());

            let value = clorus_chan_take(chan);
            assert_eq!((*value).as_long(), 42);
            crate::value::clorus_release(value);

            finished_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            producer.join().unwrap();
            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_parked_take_resumes_on_put_without_waiting_thread() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        unsafe {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(1));
            let task = ParkedTask::new(record_parked_value, std::ptr::null_mut(), std::ptr::null_mut());
            channel.park_take(task);
            assert_eq!(PARKED_VALUE.load(Ordering::SeqCst), -1);

            let value = Value::long(73);
            assert!(channel.put(value));
            wait_for_atomic(&PARKED_VALUE, 73);
            crate::value::clorus_release(value);
        }
    }

    #[test]
    fn test_late_parked_take_wakes_blocked_put() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        for timed in [false, true] {
            unsafe {
                PARKED_VALUE.store(-1, Ordering::SeqCst);
                let chan = clorus_chan(0);
                crate::value::clorus_retain(chan);
                let chan_addr = chan as usize;
                let (started_tx, started_rx) = mpsc::channel();
                let (finished_tx, finished_rx) = mpsc::channel();
                let producer = thread::spawn(move || {
                    let chan = chan_addr as *mut Value;
                    let channel = &*((*chan).as_ptr() as *mut ClorusChannel);
                    let value = Value::long(73);
                    started_tx.send(()).unwrap();
                    let accepted = if timed {
                        channel.put_timeout(value, 5_000)
                    } else {
                        channel.put(value)
                    };
                    crate::value::clorus_release(value);
                    crate::value::clorus_release(chan);
                    finished_tx.send(accepted).unwrap();
                });
                started_rx.recv().unwrap();
                assert!(finished_rx.recv_timeout(Duration::from_millis(50)).is_err());
                let channel = &*((*chan).as_ptr() as *mut ClorusChannel);
                channel.park_take(ParkedTask::new(
                    record_parked_value,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ));
                let accepted = finished_rx.recv_timeout(Duration::from_secs(1));
                // Always unblock/join the producer, even on the regression.
                channel.close();
                producer.join().unwrap();
                crate::value::clorus_release(chan);
                assert_eq!(accepted, Ok(true), "late parked take did not wake producer (timed={timed})");
                wait_for_atomic(&PARKED_VALUE, 73);
            }
        }
    }

    #[test]
    fn test_close_resumes_parked_take_without_waiting_thread() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        unsafe {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            channel.park_take(ParkedTask::new(
                record_parked_value,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ));

            channel.close();
            // `as_long` represents nil as zero.  The callback's successful
            // execution is the property under test: close must dispatch the
            // suspended continuation without requiring a blocked taker.
            wait_for_atomic(&PARKED_VALUE, 0);
        }
    }

    #[test]
    fn test_parked_put_resumes_when_take_frees_capacity() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        unsafe {
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(1));
            let first = Value::long(1);
            assert!(channel.put(first));
            let second = Value::long(2);
            channel.park_put(
                ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()),
                second,
            );
            assert_eq!(PARKED_PUT_RESULT.load(Ordering::SeqCst), -1);
            let taken = channel.take();
            assert_eq!((*taken).as_long(), 1);
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            let admitted = channel.take();
            assert_eq!((*admitted).as_long(), 2);
            crate::value::clorus_release(first);
            crate::value::clorus_release(second);
            crate::value::clorus_release(taken);
            crate::value::clorus_release(admitted);
        }
    }

    #[test]
    fn test_parked_put_rendezvouses_with_later_take_on_unbuffered_channel() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        unsafe {
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            let value = Value::long(27);
            channel.park_put(
                ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()),
                value,
            );
            assert_eq!(PARKED_PUT_RESULT.load(Ordering::SeqCst), -1);

            let taken = channel.take();
            assert_eq!((*taken).as_long(), 27);
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            crate::value::clorus_release(value);
            crate::value::clorus_release(taken);
        }
    }

    #[test]
    fn test_parked_taker_and_putter_rendezvous_without_buffering() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        unsafe {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            channel.park_take(ParkedTask::new(
                record_parked_value,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ));

            let value = Value::long(91);
            channel.park_put(
                ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()),
                value,
            );
            wait_for_atomic(&PARKED_VALUE, 91);
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            crate::value::clorus_release(value);
        }
    }

    #[test]
    fn test_thousands_of_parked_takers_queue_and_drain() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        const TASKS: usize = 1_024;

        unsafe {
            PARKED_RESUME_COUNT.store(0, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));

            // Registration is synchronous and only stores continuations in
            // the channel queue. It must not require one worker per task.
            for _ in 0..TASKS {
                channel.park_take(ParkedTask::new(
                    count_parked_resume,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ));
            }

            for value in 0..TASKS {
                let value = Value::long(value as i64);
                assert!(channel.put(value));
                crate::value::clorus_release(value);
            }

            wait_for_count(TASKS);
        }
    }
}
