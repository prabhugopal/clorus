//! CSP-style Channels for Clorus
//!
//! Channels provide message passing between threads/go-blocks.
//! Inspired by Go channels and Clojure's core.async.
//!
//! Example:
//! ```clojure
//! (def ch (chan 10))
//! (>!! ch 42)      ; Put (blocks if full)
//! (println (<!! ch))  ; Take (blocks if empty)
//! (close! ch)
//! ```

use crate::value::{Value, ValueTag};
use crate::parking::ParkedTask;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Condvar, OnceLock};
use std::time::Duration;

mod selection;
use selection::{Claimed, Waiter};

/// Channel ID type
pub type ChannelId = u64;

/// How a channel's buffer takes a value when it is full, as core.async's
/// buffers: a fixed buffer makes the put wait; a sliding buffer drops its
/// oldest value; a dropping buffer drops the new one; a promise buffer
/// keeps its first value for every take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BufferKind {
    Fixed,
    Sliding,
    Dropping,
    Promise,
}

/// A channel's buffer: the values put and not yet taken, owned.
struct Buffer {
    items: VecDeque<*mut Value>,
    kind: BufferKind,
    /// The size of a sliding or dropping buffer.
    size: usize,
}

impl Buffer {
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    /// Add `value` (owned), as the buffer's kind does when it is full.
    fn add(&mut self, value: *mut Value) {
        match self.kind {
            BufferKind::Sliding if self.items.len() >= self.size => {
                if let Some(oldest) = self.items.pop_front() {
                    unsafe { crate::value::clorus_release(oldest) };
                }
                self.items.push_back(value);
            }
            BufferKind::Dropping if self.items.len() >= self.size => unsafe { crate::value::clorus_release(value) },
            BufferKind::Promise if !self.items.is_empty() => unsafe { crate::value::clorus_release(value) },
            _ => self.items.push_back(value),
        }
    }

    /// The next value (owned): a promise buffer keeps its value.
    fn remove(&mut self) -> Option<*mut Value> {
        if self.kind == BufferKind::Promise {
            let value = *self.items.front()?;
            unsafe { crate::value::clorus_retain(value) };
            return Some(value);
        }
        self.items.pop_front()
    }
}

/// A channel's transducer, as two functions of the program's: `step`
/// takes a value put and gives `[outputs finished?]`, and `complete`
/// gives the outputs a close flushes. Both retained.
struct Xform {
    step: *mut Value,
    complete: *mut Value,
}

/// Mutable channel state guarded by one lock so a close, a buffered value, and
/// the rendezvous waiter count are observed atomically by putters and takers.
/// Keeping those facts under separate locks makes it possible to lose the
/// handoff that an unbuffered channel depends on.
struct ChannelState {
    buffer: Buffer,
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
            unsafe { crate::value::clorus_release(value) }
        }
    }
}

/// A CSP-style channel
pub struct ClorusChannel {
    /// Buffer, close state, and rendezvous waiter count.
    state: Mutex<ChannelState>,

    /// Maximum capacity (None = unbounded)
    capacity: Option<usize>,

    /// Condition variable for "not full" (signals putters)
    not_full: Arc<Condvar>,

    /// Condition variable for "not empty" (signals takers)
    not_empty: Arc<Condvar>,

    /// Channel ID
    id: ChannelId,

    /// The transducer values put go through, if any.
    xform: Option<Xform>,

    /// Held while the transducer runs, so puts are transformed one at a
    /// time, in order; never held with `state` while Clorus code runs.
    xform_lock: Mutex<()>,
}

use std::sync::atomic::{AtomicU64, Ordering};
static CHANNEL_COUNTER: AtomicU64 = AtomicU64::new(0);

impl ClorusChannel {
    /// Create a new channel with optional capacity
    ///
    /// - capacity = None: unbounded channel
    /// - capacity = Some(0): rendezvous channel (synchronous)
    /// - capacity = Some(n): buffered channel
    pub fn new(capacity: Option<usize>) -> Self {
        Self::with(capacity, BufferKind::Fixed, None)
    }

    /// A channel of `capacity` whose buffer is of `kind`, with a
    /// transducer when `xform` is given.
    fn with(capacity: Option<usize>, kind: BufferKind, xform: Option<Xform>) -> Self {
        let id = CHANNEL_COUNTER.fetch_add(1, Ordering::SeqCst);

        ClorusChannel {
            state: Mutex::new(ChannelState {
                buffer: Buffer { items: VecDeque::new(), kind, size: capacity.unwrap_or(0) },
                closed: false,
                waiting_takers: 0,
                parked_takers: VecDeque::new(),
                parked_putters: VecDeque::new(),
            }),
            capacity,
            not_full: Arc::new(Condvar::new()),
            not_empty: Arc::new(Condvar::new()),
            id,
            xform,
            xform_lock: Mutex::new(()),
        }
    }

    /// Put a value into the channel (blocking)
    ///
    /// Returns true if successful, false if channel closed
    pub(crate) fn put(&self, value: *mut Value) -> bool {
        if self.xform.is_some() {
            return self.put_transformed(value, None);
        }
        let mut state = self.state.lock().unwrap();
        loop {
            if state.closed {
                return false;
            }
            if let Some(task) = Self::claim_one_parked_take(&mut state) {
                unsafe { crate::value::header_of(value).retain(); }
                drop(state);
                unsafe { task.resume(value); }
                return true;
            }
            if self.can_accept_value(&state) { break; }
            state = self.not_full.wait(state).unwrap();
        }

        // Retain the value for storage in channel
        unsafe {
            crate::value::header_of(value).retain();
        }

        // Put value in buffer
        state.buffer.add(value);

        // Notify waiting takers
        self.not_empty.notify_one();
        
        true
    }

    /// Put a value with timeout (milliseconds)
    ///
    /// Returns true if successful, false if timeout or closed
    pub(crate) fn put_timeout(&self, value: *mut Value, timeout_ms: u64) -> bool {
        if self.xform.is_some() {
            let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
            return self.put_transformed(value, Some(deadline));
        }
        let mut state = self.state.lock().unwrap();
        let timeout = Duration::from_millis(timeout_ms);

        let start = std::time::Instant::now();
        loop {
            if state.closed {
                return false;
            }
            if let Some(task) = Self::claim_one_parked_take(&mut state) {
                unsafe { crate::value::header_of(value).retain(); }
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
            crate::value::header_of(value).retain();
        }

        state.buffer.add(value);
        self.not_empty.notify_one();
        
        true
    }

    /// Take a value from the channel (blocking)
    ///
    /// Returns the value, or nil if channel closed and empty
    pub fn take(&self) -> *mut Value {
        let value = self.take_waiting();
        self.after_take();
        value
    }

    fn take_waiting(&self) -> *mut Value {
        let mut state = self.state.lock().unwrap();
        let mut registered_rendezvous_take = false;

        loop {
            if let Some(value) = state.buffer.remove() {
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
                            }

            state = self.not_empty.wait(state).unwrap();
        }
    }

    /// Take a value with timeout (milliseconds)
    ///
    /// Returns the value, or nil if timeout/closed
    pub fn take_timeout(&self, timeout_ms: u64) -> *mut Value {
        let value = self.take_waiting_timeout(timeout_ms);
        self.after_take();
        value
    }

    fn take_waiting_timeout(&self, timeout_ms: u64) -> *mut Value {
        let mut state = self.state.lock().unwrap();
        let timeout = Duration::from_millis(timeout_ms);
        let mut registered_rendezvous_take = false;
        let start = std::time::Instant::now();
        loop {
            if let Some(value) = state.buffer.remove() {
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
        let _transforming = self.xform.as_ref().map(|_| self.xform_lock.lock().unwrap());
        self.close_holding_xform(false);
    }

    /// Close the channel, the transducer lock held when there is one: a
    /// transducer's completion adds what it flushes, takes waiting get what
    /// is buffered, and the rest get nil. Waiting puts are still delivered,
    /// as core.async's are, unless `abort` (a transducer finished early),
    /// which rejects them.
    fn close_holding_xform(&self, abort: bool) {
        if self.is_closed() && !abort {
            return;
        }
        let flushed = match &self.xform {
            Some(xform) if !self.is_closed() => unsafe { outputs(xform.complete, &[]).0 },
            _ => Vec::new(),
        };
        let (deliveries, parked_takers, parked_putters) = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            for value in flushed {
                state.buffer.add(value);
            }
            let deliveries = Self::deliver_buffered(&mut state);
            let takers = if state.buffer.is_empty() && state.parked_putters.is_empty() {
                std::mem::take(&mut state.parked_takers)
            } else {
                VecDeque::new()
            };
            let putters = if abort { std::mem::take(&mut state.parked_putters) } else { VecDeque::new() };
            (deliveries, takers, putters)
        };

        // Wake all waiting threads
        self.not_full.notify_all();
        self.not_empty.notify_all();
        
        for (task, value) in deliveries {
            unsafe { task.resume(value); }
        }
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

    /// Buffered values handed to parked takes, claimed: (task, value)
    /// pairs to resume once the lock is released.
    fn deliver_buffered(state: &mut ChannelState) -> Vec<(Claimed, *mut Value)> {
        let mut out = Vec::new();
        while !state.buffer.is_empty() {
            let Some(task) = Self::claim_one_parked_take(state) else { break };
            out.push((task, state.buffer.remove().expect("a buffered value")));
        }
        out
    }

    /// A put to a channel with a transducer: wait (until `deadline`, if
    /// given) for room, then add what the transducer makes of `value`
    /// (borrowed), however many values that is, as core.async does. False
    /// when closed, or out of time.
    fn put_transformed(&self, value: *mut Value, deadline: Option<std::time::Instant>) -> bool {
        loop {
            {
                let mut state = self.state.lock().unwrap();
                loop {
                    if state.closed {
                        return false;
                    }
                    if self.can_buffer_value(&state) {
                        break;
                    }
                    state = match deadline {
                        None => self.not_full.wait(state).unwrap(),
                        Some(deadline) => {
                            let now = std::time::Instant::now();
                            if now >= deadline {
                                return false;
                            }
                            self.not_full.wait_timeout(state, deadline - now).unwrap().0
                        }
                    };
                }
            }
            let _transforming = self.xform_lock.lock().unwrap();
            {
                let state = self.state.lock().unwrap();
                if state.closed {
                    return false;
                }
                if !self.can_buffer_value(&state) {
                    continue;
                }
            }
            self.add_transformed(value);
            return true;
        }
    }

    /// Add what the transducer makes of `value` (borrowed), the transducer
    /// lock held; close the channel when the transducer finished.
    fn add_transformed(&self, value: *mut Value) {
        let xform = self.xform.as_ref().expect("a transducer");
        let (values, finished) = unsafe { outputs(xform.step, &[value]) };
        let deliveries = {
            let mut state = self.state.lock().unwrap();
            for value in values {
                state.buffer.add(value);
            }
            Self::deliver_buffered(&mut state)
        };
        self.not_empty.notify_all();
        for (task, value) in deliveries {
            unsafe { task.resume(value); }
        }
                if finished {
            self.close_holding_xform(true);
        }
    }

    /// A parking put to a channel with a transducer: done now when there is
    /// room, else waiting, its value untransformed until there is.
    fn park_put_transformed(&self, mut waiter: Waiter, value: *mut Value) {
        let _transforming = self.xform_lock.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        if !waiter.is_active() {
            return;
        }
        if state.closed {
            let task = waiter.claim();
            drop(state);
            if let Some(task) = task {
                unsafe { task.resume(Value::boolean(false)); }
            }
            return;
        }
        if self.can_buffer_value(&state) {
            let Some(task) = waiter.claim() else { return };
            drop(state);
            self.add_transformed(value);
            unsafe { task.resume(Value::boolean(true)); }
            return;
        }
        unsafe { crate::value::header_of(value).retain(); }
        state.parked_putters.push_back(ParkedPut { task: waiter, value: Some(value) });
        drop(state);
            }

    /// After a take from a channel with a transducer, let waiting puts
    /// through it while the buffer has room.
    fn after_take(&self) {
        if self.xform.is_none() {
            return;
        }
        loop {
            let _transforming = self.xform_lock.lock().unwrap();
            let (task, value) = {
                let mut state = self.state.lock().unwrap();
                if !self.can_buffer_value(&state) {
                    return;
                }
                match Self::pop_parked_put(&mut state) {
                    Some(put) => put,
                    None => return,
                }
            };
            self.add_transformed(value);
            unsafe { crate::value::clorus_release(value) };
            unsafe { task.resume(Value::boolean(true)); }
        }
    }

    /// Check if channel is closed
    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    /// Whether a value can be placed in the buffer itself.
    fn can_buffer_value(&self, state: &ChannelState) -> bool {
        // Sliding, dropping and promise buffers never make a put wait.
        if state.buffer.kind != BufferKind::Fixed {
            return true;
        }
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
        unsafe { crate::value::clorus_retain(value) };
        unsafe { crate::value::clorus_release(value) };
        self.not_full.notify_one();
                value
    }

    fn admit_one_parked_put(&self, state: &mut ChannelState) -> Option<Claimed> {
        if self.xform.is_some() {
            return None;
        }
        // A queued put can only be admitted into actual buffer capacity. It
        // must not consume the presence of a parked taker here: that would
        // put a value into a zero-capacity channel instead of rendezvousing.
        if !self.can_buffer_value(state) {
            return None;
        }
        let (task, value) = self.take_one_parked_put(state)?;
        state.buffer.add(value);
        self.not_empty.notify_one();
        Some(task)
    }

    fn take_one_parked_put(&self, state: &mut ChannelState) -> Option<(Claimed, *mut Value)> {
        if self.xform.is_some() {
            return None;
        }
        Self::pop_parked_put(state)
    }

    /// The first waiting put still waiting, claimed, with its value.
    fn pop_parked_put(state: &mut ChannelState) -> Option<(Claimed, *mut Value)> {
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
        let value = self.try_take_now();
        self.after_take();
        value
    }

    fn try_take_now(&self) -> Option<*mut Value> {
        let mut state = self.state.lock().unwrap();

        if let Some(value) = state.buffer.remove() {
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

    fn park_take_waiter(&self, waiter: Waiter) {
        self.park_take_now(waiter);
        self.after_take();
    }

    fn park_take_now(&self, mut waiter: Waiter) {
        let mut state = self.state.lock().unwrap();
        if !waiter.is_active() { return; }
        if !state.buffer.is_empty() {
            // Commit before consuming: a selection may have won elsewhere.
            let Some(task) = waiter.claim() else { return; };
            let value = state.buffer.remove().unwrap();
            let put_task = self.admit_one_parked_put(&mut state);
            self.not_full.notify_one();
            drop(state);
            unsafe { task.resume(value); }
            if let Some(task) = put_task { unsafe { task.resume(Value::boolean(true)); } }
            return;
        }
        let mut i = 0;
        while self.xform.is_none() && i < state.parked_putters.len() {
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
                    }
    }

    /// Register a non-blocking put. The caller lends `value`; a queued put
    /// retains it until a taker or close resolves the operation.
    pub fn park_put(&self, task: ParkedTask, value: *mut Value) {
        self.park_put_waiter(task.into(), value);
    }

    fn park_put_waiter(&self, waiter: Waiter, value: *mut Value) {
        if self.xform.is_some() {
            self.park_put_transformed(waiter, value);
        } else {
            self.park_put_now(waiter, value);
        }
    }

    fn park_put_now(&self, mut waiter: Waiter, value: *mut Value) {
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
                unsafe { crate::value::header_of(value).retain(); }
                drop(state);
                unsafe {
                    take_task.resume(value);
                    put_task.resume(Value::boolean(true));
                }
                                return;
            }
            if !waiter.is_active() { return; }
            i += 1;
        }
        if self.can_accept_value(&state) {
            let Some(task) = waiter.claim() else { return; };
            unsafe { crate::value::header_of(value).retain(); }
            state.buffer.add(value);
            self.not_empty.notify_one();
            drop(state);
            unsafe { task.resume(Value::boolean(true)); }
        } else {
            unsafe { crate::value::header_of(value).retain(); }
            state.parked_putters.push_back(ParkedPut { task: waiter, value: Some(value) });
            drop(state);
        }
            }

}

impl Drop for ClorusChannel {
    fn drop(&mut self) {
        // Release all values in buffer
        let state = self.state.lock().unwrap();
        for value in state.buffer.items.iter() {
            unsafe { crate::value::clorus_release(*value) };
        }
        if let Some(xform) = &self.xform {
            unsafe { crate::value::clorus_release(xform.step) };
            unsafe { crate::value::clorus_release(xform.complete) };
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
///
/// # Safety
///
/// `chan_val` and `value` are live values (`chan_val` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_put(chan_val: *mut Value, value: *mut Value) -> *mut Value {
    unsafe {
        if chan_val.is_null() || crate::value::header_of(chan_val).tag() != ValueTag::Channel {
            return crate::error::cast(chan_val, "Channel");
        }

        let chan_ptr = (*chan_val).as_ptr() as *mut ClorusChannel;
        let result = (*chan_ptr).put(value);

        Value::boolean(result)
    }
}

/// Put `value` into a channel only if it has room now, as Java's
/// `BlockingQueue.offer`: true if it was put. Borrows both.
///
/// # Safety
///
/// `chan_val` and `value` are live values (`chan_val` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_offer(chan_val: *mut Value, value: *mut Value) -> *mut Value {
    unsafe {
        if chan_val.is_null() || crate::value::tag_of(chan_val) != ValueTag::Channel {
            return crate::error::cast(chan_val, "Channel");
        }
        let chan = &*((*chan_val).as_ptr() as *const ClorusChannel);
        Value::boolean(!value.is_null() && chan.put_timeout(value, 0))
    }
}

/// Take a value from a channel (blocking)
///
/// (<!! chan) => value or nil
///
/// # Safety
///
/// `chan_val` is a live value (`chan_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_take(chan_val: *mut Value) -> *mut Value {
    unsafe {
        if chan_val.is_null() || crate::value::header_of(chan_val).tag() != ValueTag::Channel {
            return crate::error::cast(chan_val, "Channel");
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
    let continuation = unsafe { std::mem::transmute::<
        *mut Value,
        unsafe extern "C" fn(*mut Value, *mut Value, *mut Value) -> *mut Value,
    >(continuation) };
    Some(unsafe { ParkedTask::new(continuation, captures, result_channel) })
}

/// Register a compiled continuation for a parking take. `continuation` uses
/// `ParkedTask`'s `(captures, resumed-value, result-channel)` ABI.
///
/// # Safety
///
/// `chan_val`, `continuation`, `captures` and `result_channel` are live values (`chan_val`
/// may be null), borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_park_take(
    chan_val: *mut Value,
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> *mut Value {
    if chan_val.is_null() || unsafe { crate::value::header_of(chan_val) }.tag() != ValueTag::Channel {
        if let Some(task) = unsafe { parked_task_from_ffi(continuation, captures, result_channel) } {
            unsafe { task.resume(Value::nil()) };
        }
        return Value::nil();
    }
    let channel = unsafe { (*chan_val).as_ptr() } as *mut ClorusChannel;
    if let Some(task) = unsafe { parked_task_from_ffi(continuation, captures, result_channel) } {
        unsafe { (*channel).park_take(task) };
    }
    Value::nil()
}

/// Register a compiled continuation for a parking put.
///
/// # Safety
///
/// `chan_val`, `value`, `continuation`, `captures` and `result_channel` are live values,
/// borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_park_put(
    chan_val: *mut Value,
    value: *mut Value,
    continuation: *mut Value,
    captures: *mut Value,
    result_channel: *mut Value,
) -> *mut Value {
    unsafe {
        let task = parked_task_from_ffi(continuation, captures, result_channel);
        if chan_val.is_null() || value.is_null() || crate::value::header_of(chan_val).tag() != ValueTag::Channel {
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
///
/// # Safety
///
/// `ports`, `continuation`, `captures` and `result_channel` are live values, borrowed: see
/// the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_park_alts(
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
///
/// # Safety
///
/// `chan_val` is a live value (`chan_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_close(chan_val: *mut Value) -> *mut Value {
    unsafe {
        if chan_val.is_null() || crate::value::header_of(chan_val).tag() != ValueTag::Channel {
            return crate::error::cast(chan_val, "Channel");
        }
        (*((*chan_val).as_ptr() as *mut ClorusChannel)).close();
        Value::nil()
    }
}

/// Call `f` (a transducer step or completion function) with `args`
/// (borrowed): the values it gives, owned, and whether the transducer
/// finished. `f` gives `[outputs finished?]`, or just the outputs; an
/// exception it throws (its own handler already ran) is reported and
/// gives nothing.
unsafe fn outputs(f: *mut Value, args: &[*mut Value]) -> (Vec<*mut Value>, bool) {
    let result = unsafe { crate::function::clorus_function_call(f, args.as_ptr(), args.len() as i32) };
    if unsafe { crate::value::clorus_is_exception(result) } {
        unsafe { crate::value::clorus_release(crate::writer::write_err(&format!("{}\n", crate::trace::report(result)))) };
        unsafe { crate::value::clorus_release(result) };
        return (Vec::new(), false);
    }
    let pair = !result.is_null()
        && unsafe { crate::value::tag_of(result) } == ValueTag::Vector
        && unsafe { crate::vector::clorus_vector_count(result) } == 2
        && args.len() == 1;
    let (items, finished) = if pair {
        let finished = unsafe { crate::vector::clorus_vector_nth(result, 1) };
        let done = !finished.is_null() && unsafe { crate::value::clorus_is_truthy(finished) } != 0;
        unsafe { crate::value::clorus_release(finished) };
        (unsafe { crate::vector::clorus_vector_nth(result, 0) }, done)
    } else {
        unsafe { crate::value::clorus_retain(result) };
        (result, false)
    };
    unsafe { crate::value::clorus_release(result) };
    let count = if items.is_null() || unsafe { crate::value::tag_of(items) } == ValueTag::Nil { 0 } else { unsafe { crate::collections::clorus_count(items) } };
    let values = (0..count).map(|i| crate::collections::clorus_nth(items, i)).collect();
    unsafe { crate::value::clorus_release(items) };
    (values, finished)
}

/// The channel `val` is, borrowed.
unsafe fn channel_of<'a>(val: *mut Value) -> Option<&'a ClorusChannel> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Channel).then(|| unsafe { &*((*val).as_ptr() as *const ClorusChannel) })
}

/// `(chan ...)`'s channel: `size` its buffer's size (nil for none, an
/// unbuffered channel), `kind` the buffer's kind (`:fixed`, `:sliding`,
/// `:dropping` or `:promise`), and `step` and `complete` a transducer's
/// functions (see `outputs`), or nil. Borrows its arguments.
///
/// # Safety
///
/// `size`, `kind`, `step` and `complete` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_new(size: *mut Value, kind: *mut Value, step: *mut Value, complete: *mut Value) -> *mut Value {
    let capacity = match unsafe { crate::host::int_arg(size) } {
        Some(n) => Some(n.max(0) as usize),
        None => Some(0),
    };
    let kind = match (!kind.is_null() && unsafe { crate::value::tag_of(kind) } == ValueTag::Keyword).then(|| unsafe { (*kind).as_keyword() }) {
        Some("sliding") => BufferKind::Sliding,
        Some("dropping") => BufferKind::Dropping,
        Some("promise") => BufferKind::Promise,
        _ => BufferKind::Fixed,
    };
    let present = |f: *mut Value| !f.is_null() && unsafe { crate::value::tag_of(f) } != ValueTag::Nil;
    let xform = (present(step) && present(complete)).then(|| {
        unsafe { crate::value::clorus_retain(step) };
        unsafe { crate::value::clorus_retain(complete) };
        Xform { step, complete }
    });
    let chan = Box::new(ClorusChannel::with(capacity, kind, xform));
    Value::from_ptr(ValueTag::Channel, Box::into_raw(chan) as *mut u8)
}

/// `(poll! c)`: a value taken from `c` now, or nil when there is none (or
/// it is closed). Borrows `c`.
///
/// # Safety
///
/// `chan_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_poll(chan_val: *mut Value) -> *mut Value {
    unsafe {
        match channel_of(chan_val) {
            Some(chan) => chan.try_take().unwrap_or_else(Value::nil),
            None => crate::error::cast(chan_val, "Channel"),
        }
    }
}

/// Whether the channel `c` is closed. Borrows `c`.
///
/// # Safety
///
/// `chan_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_closed(chan_val: *mut Value) -> *mut Value {
    unsafe {
        match channel_of(chan_val) {
            Some(chan) => Value::boolean(chan.is_closed()),
            None => crate::error::cast(chan_val, "Channel"),
        }
    }
}

/// The first of `ports` (channels to take from, `[channel value]` puts),
/// in order, that completes now, as `[value port]`: a take's value, or a
/// put's true (false on a closed channel). Nil when none does. Borrows
/// `ports`.
///
/// # Safety
///
/// `ports` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_chan_alts_now(ports: *mut Value) -> *mut Value {
    let count = if ports.is_null() || unsafe { crate::value::tag_of(ports) } == ValueTag::Nil { 0 } else { unsafe { crate::collections::clorus_count(ports) } };
    for i in 0..count {
        let port = crate::collections::clorus_nth(ports, i);
        let done = if let Some(chan) = unsafe { channel_of(port) } {
            chan.try_take().map(|value| (value, port))
        } else {
            let target = crate::collections::clorus_nth(port, 0);
            let value = crate::collections::clorus_nth(port, 1);
            let done = unsafe { channel_of(target) }.and_then(|chan| {
                if chan.is_closed() {
                    Some(Value::boolean(false))
                } else {
                    chan.put_timeout(value, 0).then(|| Value::boolean(true))
                }
            });
            unsafe { crate::value::clorus_release(value) };
            match done {
                Some(result) => {
                    unsafe { crate::value::clorus_release(port) };
                    Some((result, target))
                }
                None => {
                    unsafe { crate::value::clorus_release(target) };
                    None
                }
            }
        };
        match done {
            Some((value, port)) => {
                let empty = crate::vector::clorus_vector_empty();
                let one = unsafe { crate::vector::clorus_vector_conj(empty, value) };
                let pair = unsafe { crate::vector::clorus_vector_conj(one, port) };
                for owned in [empty, one, value, port] {
                    unsafe { crate::value::clorus_release(owned) };
                }
                return pair;
            }
            None => unsafe { crate::value::clorus_release(port) },
        }
    }
    Value::nil()
}

/// `(timeout ms)`: a channel that closes after `ms` milliseconds. One
/// timer thread closes every timeout channel, in deadline order.
///
/// # Safety
///
/// `ms` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_timeout(ms: *mut Value) -> *mut Value {
    use std::collections::BinaryHeap;
    use std::cmp::Reverse;
    use std::time::Instant;
    struct Timer {
        due: Mutex<BinaryHeap<Reverse<(Instant, u64, usize)>>>,
        changed: Condvar,
    }
    static TIMER: OnceLock<&'static Timer> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let timer = *TIMER.get_or_init(|| {
        let timer: &'static Timer = Box::leak(Box::new(Timer { due: Mutex::new(BinaryHeap::new()), changed: Condvar::new() }));
        std::thread::Builder::new()
            .name("clorus-timeout".into())
            .spawn(move || {
                let mut due = timer.due.lock().unwrap();
                loop {
                    let now = Instant::now();
                    match due.peek() {
                        Some(Reverse((when, _, _))) if *when <= now => {
                            let Reverse((_, _, chan)) = due.pop().expect("a due timeout");
                            let chan = chan as *mut Value;
                            drop(due);
                            unsafe {
                                if let Some(c) = channel_of(chan) {
                                    c.close();
                                }
                            }
                            unsafe { crate::value::clorus_release(chan) };
                            due = timer.due.lock().unwrap();
                        }
                        Some(Reverse((when, _, _))) => {
                            let wait = *when - now;
                            due = timer.changed.wait_timeout(due, wait).unwrap().0;
                        }
                        None => due = timer.changed.wait(due).unwrap(),
                    }
                }
            })
            .expect("the timeout thread starts");
        timer
    });
    let millis = unsafe { crate::host::int_arg(ms) };
    let Some(millis) = millis else {
        return crate::error::cast(ms, "Number");
    };
    let chan = clorus_chan(0);
    unsafe { crate::value::clorus_retain(chan) };
    let when = Instant::now() + Duration::from_millis(millis.max(0) as u64);
    timer.due.lock().unwrap().push(Reverse((when, NEXT.fetch_add(1, Ordering::Relaxed), chan as usize)));
    timer.changed.notify_one();
    chan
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
        PARKED_VALUE.store(unsafe { crate::value::long_of(value) }, Ordering::SeqCst);
        Value::nil()
    }

    unsafe extern "C" fn record_parked_put(
        _captures: *mut Value,
        value: *mut Value,
        _result_channel: *mut Value,
    ) -> *mut Value {
        PARKED_PUT_RESULT.store(if unsafe { (*value).as_bool() } { 1 } else { 0 }, Ordering::SeqCst);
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
            assert_eq!(crate::value::header_of(chan).tag(), ValueTag::Channel);
            crate::value::clorus_release(chan);
        }
    }

    #[test]
    fn test_channel_put_take() {
        let chan = clorus_chan(10);

        // Put a value
        let val = Value::double(42.0);
        let put_result = unsafe { clorus_chan_put(chan, val) };
        unsafe { assert!((*put_result).as_bool()); }

        // Take the value
        let taken = unsafe { clorus_chan_take(chan) };
        unsafe { assert_eq!((*taken).as_double(), 42.0); }

        unsafe { crate::value::clorus_release(put_result) };
        unsafe { crate::value::clorus_release(taken) };
        unsafe { crate::value::clorus_release(chan) };
    }

    #[test]
    fn test_channel_close() {
        let chan = clorus_chan(10);

        // Close channel
        unsafe { clorus_chan_close(chan) };

        // Put should fail
        let val = Value::double(42.0);
        let put_result = unsafe { clorus_chan_put(chan, val) };
        unsafe { assert!(!(*put_result).as_bool()); }

        // Take should return nil
        let taken = unsafe { clorus_chan_take(chan) };
        unsafe { assert_eq!(crate::value::header_of(taken).tag(), ValueTag::Nil); }

        unsafe { crate::value::clorus_release(put_result) };
        unsafe { crate::value::clorus_release(taken) };
        unsafe { crate::value::clorus_release(chan) };
    }

    #[test]
    fn test_channel_concurrent() {
        let chan = clorus_chan(5);

        // Convert to usize for thread safety (raw pointers don't implement Send)
        let chan_addr = chan as usize;

        // Spawn producer
        let producer = thread::spawn(move || {
            let chan_clone = chan_addr as *mut Value;
            for i in 0..10 {
                let val = Value::double(i as f64);
                unsafe { clorus_chan_put(chan_clone, val) };
            }
        });

        // Consumer
        let mut sum = 0.0;
        for _ in 0..10 {
            let val = unsafe { clorus_chan_take(chan) };
            sum += unsafe { (*val).as_double() };
            unsafe { crate::value::clorus_release(val) };
        }

        producer.join().unwrap();

        assert_eq!(sum, 45.0); // 0+1+2+...+9 = 45

        unsafe { crate::value::clorus_release(chan) };
    }

    #[test]
    fn test_rendezvous_channel_handoffs_only_to_waiting_taker() {
        let chan = clorus_chan(0);
        unsafe { crate::value::clorus_retain(chan) };
        let chan_addr = chan as usize;
        let (started_tx, started_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();

        let producer = thread::spawn(move || {
            let chan = chan_addr as *mut Value;
            started_tx.send(()).unwrap();
            let value = Value::long(42);
            let result = unsafe { clorus_chan_put(chan, value) };
            unsafe { assert!((*result).as_bool()); }
            unsafe { crate::value::clorus_release(result) };
            unsafe { crate::value::clorus_release(value) };
            unsafe { crate::value::clorus_release(chan) };
            finished_tx.send(()).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(finished_rx
            .recv_timeout(Duration::from_millis(25))
            .is_err());

        let value = unsafe { clorus_chan_take(chan) };
        unsafe { assert_eq!(crate::value::long_of(value), 42); }
        unsafe { crate::value::clorus_release(value) };

        finished_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        producer.join().unwrap();
        unsafe { crate::value::clorus_release(chan) };
    }

    #[test]
    fn test_parked_take_resumes_on_put_without_waiting_thread() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(1));
            let task = unsafe { ParkedTask::new(record_parked_value, std::ptr::null_mut(), std::ptr::null_mut()) };
            channel.park_take(task);
            assert_eq!(PARKED_VALUE.load(Ordering::SeqCst), -1);

            let value = Value::long(73);
            assert!(channel.put(value));
            wait_for_atomic(&PARKED_VALUE, 73);
            unsafe { crate::value::clorus_release(value) };
        }
    }

    #[test]
    fn test_late_parked_take_wakes_blocked_put() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        for timed in [false, true] {
            {
                PARKED_VALUE.store(-1, Ordering::SeqCst);
                let chan = clorus_chan(0);
                unsafe { crate::value::clorus_retain(chan) };
                let chan_addr = chan as usize;
                let (started_tx, started_rx) = mpsc::channel();
                let (finished_tx, finished_rx) = mpsc::channel();
                let producer = thread::spawn(move || {
                    let chan = chan_addr as *mut Value;
                    let channel = unsafe { &*((*chan).as_ptr() as *mut ClorusChannel) };
                    let value = Value::long(73);
                    started_tx.send(()).unwrap();
                    let accepted = if timed {
                        channel.put_timeout(value, 5_000)
                    } else {
                        channel.put(value)
                    };
                    unsafe { crate::value::clorus_release(value) };
                    unsafe { crate::value::clorus_release(chan) };
                    finished_tx.send(accepted).unwrap();
                });
                started_rx.recv().unwrap();
                assert!(finished_rx.recv_timeout(Duration::from_millis(50)).is_err());
                let channel = unsafe { &*((*chan).as_ptr() as *mut ClorusChannel) };
                channel.park_take(unsafe { ParkedTask::new(
                    record_parked_value,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) });
                let accepted = finished_rx.recv_timeout(Duration::from_secs(1));
                // Always unblock/join the producer, even on the regression.
                channel.close();
                producer.join().unwrap();
                unsafe { crate::value::clorus_release(chan) };
                assert_eq!(accepted, Ok(true), "late parked take did not wake producer (timed={timed})");
                wait_for_atomic(&PARKED_VALUE, 73);
            }
        }
    }

    #[test]
    fn test_close_resumes_parked_take_without_waiting_thread() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            channel.park_take(unsafe { ParkedTask::new(
                record_parked_value,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) });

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
        {
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(1));
            let first = Value::long(1);
            assert!(channel.put(first));
            let second = Value::long(2);
            channel.park_put(
                unsafe { ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()) },
                second,
            );
            assert_eq!(PARKED_PUT_RESULT.load(Ordering::SeqCst), -1);
            let taken = channel.take();
            unsafe { assert_eq!(crate::value::long_of(taken), 1); }
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            let admitted = channel.take();
            unsafe { assert_eq!(crate::value::long_of(admitted), 2); }
            unsafe { crate::value::clorus_release(first) };
            unsafe { crate::value::clorus_release(second) };
            unsafe { crate::value::clorus_release(taken) };
            unsafe { crate::value::clorus_release(admitted) };
        }
    }

    #[test]
    fn test_parked_put_rendezvouses_with_later_take_on_unbuffered_channel() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        {
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            let value = Value::long(27);
            channel.park_put(
                unsafe { ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()) },
                value,
            );
            assert_eq!(PARKED_PUT_RESULT.load(Ordering::SeqCst), -1);

            let taken = channel.take();
            unsafe { assert_eq!(crate::value::long_of(taken), 27); }
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            unsafe { crate::value::clorus_release(value) };
            unsafe { crate::value::clorus_release(taken) };
        }
    }

    #[test]
    fn test_parked_taker_and_putter_rendezvous_without_buffering() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        {
            PARKED_VALUE.store(-1, Ordering::SeqCst);
            PARKED_PUT_RESULT.store(-1, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));
            channel.park_take(unsafe { ParkedTask::new(
                record_parked_value,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) });

            let value = Value::long(91);
            channel.park_put(
                unsafe { ParkedTask::new(record_parked_put, std::ptr::null_mut(), std::ptr::null_mut()) },
                value,
            );
            wait_for_atomic(&PARKED_VALUE, 91);
            wait_for_atomic(&PARKED_PUT_RESULT, 1);
            unsafe { crate::value::clorus_release(value) };
        }
    }

    #[test]
    fn test_thousands_of_parked_takers_queue_and_drain() {
        let _guard = PARKING_TEST_LOCK.lock().unwrap();
        const TASKS: usize = 1_024;

        {
            PARKED_RESUME_COUNT.store(0, Ordering::SeqCst);
            let channel = ClorusChannel::new(Some(0));

            // Registration is synchronous and only stores continuations in
            // the channel queue. It must not require one worker per task.
            for _ in 0..TASKS {
                channel.park_take(unsafe { ParkedTask::new(
                    count_parked_resume,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) });
            }

            for value in 0..TASKS {
                let value = Value::long(value as i64);
                assert!(channel.put(value));
                unsafe { crate::value::clorus_release(value) };
            }

            wait_for_count(TASKS);
        }
    }
}
