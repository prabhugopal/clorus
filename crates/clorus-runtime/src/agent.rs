//! Agents, as Clojure's: a value changed by actions sent to it, run one
//! at a time, in the order sent, on other threads.
//!
//! Each action runs as its own task: on a fixed pool for `send` (as many
//! threads as processors), on the cached pool for `send-off` (for actions
//! that block; see `thread_pool::run_detached`). When one finishes, the next queued is scheduled,
//! so an agent holds no thread while idle and any number of agents share
//! the pool.
//!
//! An action that throws (or whose result the validator rejects, or a
//! watch of which throws) goes to the error handler, if there is one; in
//! `:fail` mode the agent then keeps the error and runs nothing more until
//! `restart-agent`, and sends to it throw. In `:continue` mode it goes on
//! with the next action. Actions an action sends are sent once it
//! finishes, and dropped if it fails, as are actions sent in a transaction
//! until it commits.

use crate::reference::Owned;
use crate::thread_pool::ThreadPool;
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

fn send_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let size = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        ThreadPool::new(size, "clorus-agent")
    })
}

pub struct ClorusAgent {
    state: Mutex<Owned>,
    /// The error it failed with, in `:fail` mode.
    error: Mutex<Option<Owned>>,
    /// `:continue` mode: an action's error doesn't stop it.
    continue_on_error: AtomicBool,
    error_handler: Mutex<Option<Owned>>,
    queue: Mutex<Queue>,
    /// Its validator and watches.
    pub(crate) reference: crate::reference::Reference,
}

#[derive(Default)]
struct Queue {
    actions: VecDeque<Action>,
    /// Whether an action of it is scheduled or running.
    running: bool,
}

struct Action {
    f: Owned,
    args: Vec<Owned>,
    /// The sender's bindings, in effect while it runs.
    bindings: crate::var::Bindings,
    /// Sent with `send-off`: it runs on the cached pool.
    solo: bool,
}

/// An action to send to an agent, held until the transaction or action
/// that sent it is done.
pub(crate) struct Dispatch {
    agent: Owned,
    action: Action,
}

impl Dispatch {
    pub(crate) fn dispatch(self) {
        unsafe { enqueue(self.agent, self.action) }
    }
}

thread_local! {
    /// The actions sent by the action running on this thread, sent when it
    /// finishes; None outside an action.
    static NESTED: RefCell<Option<Vec<Dispatch>>> = const { RefCell::new(None) };
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ClorusAgent {
    /// An agent of `initial` (borrowed).
    pub fn new(initial: *mut Value) -> Self {
        let initial = if initial.is_null() { Value::nil() } else { initial };
        ClorusAgent {
            state: Mutex::new(unsafe { Owned::new(initial) }),
            error: Mutex::new(None),
            continue_on_error: AtomicBool::new(false),
            error_handler: Mutex::new(None),
            queue: Mutex::new(Queue::default()),
            reference: Default::default(),
        }
    }

    /// Its state, owned.
    pub fn deref(&self) -> *mut Value {
        locked(&self.state).clone().into_raw()
    }

    fn failed(&self) -> bool {
        locked(&self.error).is_some()
    }
}

/// The agent `val` is (borrowed), or the cast error to raise.
unsafe fn agent_of<'a>(val: *mut Value) -> Result<&'a ClorusAgent, *mut Value> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::Agent {
        return Err(crate::protocols::cast_error(val, "clojure.lang.Agent"));
    }
    Ok(unsafe { &*((*val).as_ptr() as *const ClorusAgent) })
}

unsafe fn agent_at<'a>(agent: &Owned) -> &'a ClorusAgent {
    unsafe { &*((*agent.get()).as_ptr() as *const ClorusAgent) }
}

/// Queues `action` on `agent`, scheduling it if the agent is idle.
unsafe fn enqueue(agent: Owned, action: Action) {
    let a = unsafe { agent_at(&agent) };
    let mut queue = locked(&a.queue);
    let solo = action.solo;
    queue.actions.push_back(action);
    if !queue.running && !a.failed() {
        queue.running = true;
        drop(queue);
        schedule(agent, solo);
    }
}

/// Runs the agent's next action on its executor.
fn schedule(agent: Owned, solo: bool) {
    let task = move || unsafe { run_next(agent) };
    if solo {
        // On the cached pool, as Clojure's send-off is.
        crate::thread_pool::run_detached(task);
    } else {
        send_pool().execute(task);
    }
}

/// Runs the agent's next queued action, then schedules the one after, if
/// any and the agent hasn't failed.
unsafe fn run_next(agent: Owned) {
    let a = unsafe { agent_at(&agent) };
    let action = locked(&a.queue).actions.pop_front();
    if let Some(action) = action {
        unsafe { run(&agent, a, action) };
    }
    let mut queue = locked(&a.queue);
    match queue.actions.front().map(|next| next.solo) {
        Some(solo) if !a.failed() => {
            drop(queue);
            schedule(agent, solo);
        }
        _ => queue.running = false,
    }
}

/// The var `clojure.core/*agent*`, bound to the agent while its action
/// runs.
fn agent_var() -> Option<*mut crate::var::Var> {
    static VAR: OnceLock<usize> = OnceLock::new();
    if let Some(var) = VAR.get() {
        return Some(*var as *mut crate::var::Var);
    }
    let value = crate::namespace::find_var("clojure.core/*agent*")?;
    let var = unsafe { crate::var::clorus_value_as_var(value) };
    (!var.is_null()).then(|| *VAR.get_or_init(|| var as usize) as *mut crate::var::Var)
}

unsafe fn run(agent: &Owned, a: &ClorusAgent, action: Action) {
    let Action { f, args, bindings, .. } = action;
    NESTED.with(|nested| *nested.borrow_mut() = Some(Vec::new()));
    let outcome = bindings.run(|| {
        let var = agent_var();
        if let Some(var) = var {
            unsafe { crate::var::clorus_var_push_binding(var, agent.get()) };
        }
        let outcome = unsafe { apply(agent, a, &f, &args) };
        if let Some(var) = var {
            unsafe { crate::var::clorus_var_pop_binding(var) };
        }
        outcome
    });
    let sends = NESTED.with(|nested| nested.borrow_mut().take()).unwrap_or_default();
    match outcome {
        Ok(()) => sends.into_iter().for_each(Dispatch::dispatch),
        Err(error) => {
            drop(sends);
            unsafe { failed(agent, a, error) };
        }
    }
}

/// The state becomes `(f state args...)`, the validator permitting; then
/// its watches are told. The error, if any of them throws.
unsafe fn apply(agent: &Owned, a: &ClorusAgent, f: &Owned, args: &[Owned]) -> Result<(), *mut Value> {
    let old = locked(&a.state).clone();
    let mut call = Vec::with_capacity(args.len() + 1);
    call.push(old.get());
    call.extend(args.iter().map(|arg| arg.get()));
    let new = unsafe { crate::function::clorus_function_call(f.get(), call.as_ptr(), call.len() as i32) };
    if crate::error::is_exception(new) {
        return Err(new);
    }
    let new = Owned::take(new);
    (unsafe { a.reference.validate(new.get()) })?;
    *locked(&a.state) = new.clone();
    unsafe { a.reference.notify(agent.get(), old.get(), new.get()) }
}

/// An action failed, raising `exception` (taken): the handler is told its
/// error, what a `catch` would bind, and in `:fail` mode the agent keeps it.
unsafe fn failed(agent: &Owned, a: &ClorusAgent, exception: *mut Value) {
    let error = unsafe { Owned::new(crate::value::clorus_exception_payload(exception)) };
    unsafe { clorus_release(exception) };
    if let Some(handler) = locked(&a.error_handler).clone() {
        let args = [agent.get(), error.get()];
        // What the handler returns or throws is ignored, as in Clojure.
        unsafe { clorus_release(crate::function::clorus_function_call(handler.get(), args.as_ptr(), 2)) };
    }
    if !a.continue_on_error.load(Ordering::Acquire) {
        *locked(&a.error) = Some(error);
    }
}

/// The error a send to a failed agent raises.
fn failed_error() -> *mut Value {
    crate::error::raise(crate::error::Kind::Runtime, "Agent is failed, needs restart")
}

// ============================================================================
// FFI
// ============================================================================

/// `(agent x)`: an agent of x. Borrows it.
///
/// # Safety
///
/// `initial` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_agent(initial: *mut Value) -> *mut Value {
    let agent = Box::new(ClorusAgent::new(initial));
    Value::from_ptr(ValueTag::Agent, Box::into_raw(agent) as *mut u8)
}

/// `@agent`: its state.
///
/// # Safety
///
/// `agent_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_agent_deref(agent_val: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => a.deref(),
            Err(e) => e,
        }
    }
}

/// `(send agent f & args)`, `(send-off ...)` when `solo` is true: queues
/// `(f state args...)`; returns the agent. A failed agent's send raises
/// "Agent is failed, needs restart". Borrows its arguments.
///
/// # Safety
///
/// `agent_val`, `f`, `args` and `solo` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_send(agent_val: *mut Value, f: *mut Value, args: *mut Value, solo: *mut Value) -> *mut Value {
    let a = match unsafe { agent_of(agent_val) } {
        Ok(a) => a,
        Err(e) => return e,
    };
    if a.failed() {
        return failed_error();
    }
    let args = match crate::function::realize_items(args) {
        Ok(args) => args.into_iter().map(Owned::take).collect(),
        Err(e) => return e,
    };
    let action = Action {
        f: unsafe { Owned::new(f) },
        args,
        bindings: crate::var::Bindings::capture(),
        solo: unsafe { crate::value::clorus_is_truthy(solo) } != 0,
    };
    let dispatch = Dispatch { agent: unsafe { Owned::new(agent_val) }, action };
    // Held by the transaction, or by the action sending it, if any.
    let dispatch = match crate::transaction::hold_send(dispatch) {
        Ok(()) => None,
        Err(dispatch) => NESTED.with(|nested| match nested.borrow_mut().as_mut() {
            Some(held) => {
                held.push(dispatch);
                None
            }
            None => Some(dispatch),
        }),
    };
    if let Some(dispatch) = dispatch {
        dispatch.dispatch();
    }
    unsafe { clorus_retain(agent_val) };
    agent_val
}

/// `(release-pending-sends)`: sends now the actions the running action
/// sent; how many. 0 outside an action.
#[no_mangle]
pub extern "C" fn clorus_release_pending_sends() -> *mut Value {
    let sends = NESTED.with(|nested| nested.borrow_mut().as_mut().map(std::mem::take)).unwrap_or_default();
    let count = sends.len();
    sends.into_iter().for_each(Dispatch::dispatch);
    Value::long(count as i64)
}

/// Whether `val` (borrowed) is an agent that failed, as printing tells.
pub(crate) unsafe fn is_failed(val: *mut Value) -> bool {
    !val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Agent && unsafe { agent_of(val) }.is_ok_and(|a| a.failed())
}

/// How many actions are queued on the agent, not yet run.
///
/// # Safety
///
/// `agent_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_agent_queue_count(agent_val: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => Value::long(locked(&a.queue).actions.len() as i64),
            Err(e) => e,
        }
    }
}

/// `(agent-error agent)`: the error it failed with, or nil.
///
/// # Safety
///
/// `agent_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_agent_error(agent_val: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => locked(&a.error).clone().map_or_else(Value::nil, Owned::into_raw),
            Err(e) => e,
        }
    }
}

/// `(restart-agent agent state :clear-actions clear)`: a failed agent's
/// state becomes `state` (the validator permitting), its error cleared,
/// and its queued actions run (or, with `clear`, dropped). Returns state.
/// Borrows its arguments.
///
/// # Safety
///
/// `agent_val`, `state` and `clear` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_restart_agent(agent_val: *mut Value, state: *mut Value, clear: *mut Value) -> *mut Value {
    let a = match unsafe { agent_of(agent_val) } {
        Ok(a) => a,
        Err(e) => return e,
    };
    if !a.failed() {
        return crate::error::raise(crate::error::Kind::Runtime, "Agent does not need a restart");
    }
    if let Err(e) = unsafe { a.reference.validate(state) } {
        return e;
    }
    *locked(&a.state) = unsafe { Owned::new(state) };
    *locked(&a.error) = None;
    let mut queue = locked(&a.queue);
    if unsafe { crate::value::clorus_is_truthy(clear) } != 0 {
        queue.actions.clear();
    }
    if let Some(solo) = queue.actions.front().map(|next| next.solo) {
        if !queue.running {
            queue.running = true;
            drop(queue);
            schedule(unsafe { Owned::new(agent_val) }, solo);
        }
    }
    unsafe { clorus_retain(state) };
    state
}

/// `(set-error-handler! agent f)`: nil for none. Returns nil.
///
/// # Safety
///
/// `agent_val` and `f` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_error_handler(agent_val: *mut Value, f: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => {
                let f = (!f.is_null() && crate::value::tag_of(f) != ValueTag::Nil).then(|| Owned::new(f));
                *locked(&a.error_handler) = f;
                Value::nil()
            }
            Err(e) => e,
        }
    }
}

/// `(error-handler agent)`: its handler, or nil.
///
/// # Safety
///
/// `agent_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_error_handler(agent_val: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => locked(&a.error_handler).clone().map_or_else(Value::nil, Owned::into_raw),
            Err(e) => e,
        }
    }
}

/// `(set-error-mode! agent mode)`: `:continue` or `:fail`. Returns nil.
///
/// # Safety
///
/// `agent_val` and `mode` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_error_mode(agent_val: *mut Value, mode: *mut Value) -> *mut Value {
    let a = match unsafe { agent_of(agent_val) } {
        Ok(a) => a,
        Err(e) => return e,
    };
    let keyword = (!mode.is_null() && unsafe { crate::value::tag_of(mode) } == ValueTag::Keyword).then(|| unsafe { (*mode).as_keyword() }.to_string());
    match keyword.as_deref() {
        Some("continue") => a.continue_on_error.store(true, Ordering::Release),
        Some("fail") => a.continue_on_error.store(false, Ordering::Release),
        _ => {
            return crate::error::raise(
                crate::error::Kind::IllegalArgument,
                &unsafe { format!("error mode must be :continue or :fail, not {}", crate::string::print_value(mode, crate::string::PrintMode::Readable)) },
            )
        }
    }
    Value::nil()
}

/// `(error-mode agent)`: `:continue` or `:fail`.
///
/// # Safety
///
/// `agent_val` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_error_mode(agent_val: *mut Value) -> *mut Value {
    unsafe {
        match agent_of(agent_val) {
            Ok(a) => Value::keyword(if a.continue_on_error.load(Ordering::Acquire) { "continue" } else { "fail" }),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn inc(x: *mut Value, _env: *mut i8) -> *mut Value {
        unsafe { Value::long(crate::value::long_of(x) + 1) }
    }

    /// Waits until `agent`'s state is `n`, as `await` would.
    unsafe fn wait_for(agent: *mut Value, n: i64) -> bool {
        for _ in 0..2000 {
            let v = unsafe { clorus_agent_deref(agent) };
            let done = unsafe { crate::value::long_of(v) } == n;
            unsafe { clorus_release(v) };
            if done {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        false
    }

    /// More agents than pool threads all run: an idle agent holds no thread.
    #[test]
    fn more_agents_than_threads_all_run() {
        let f = unsafe { crate::function::clorus_function_new(inc as *const u8, 1, std::ptr::null(), 0) };
        let agents: Vec<*mut Value> = (0..64).map(|_| unsafe { clorus_agent(Value::long(0)) }).collect();
        for agent in &agents {
            for _ in 0..10 {
                unsafe { clorus_release(clorus_send(*agent, f, Value::nil(), Value::boolean(false))) };
            }
        }
        for agent in &agents {
            unsafe { assert!(wait_for(*agent, 10)); }
        }
        crate::value::release_all(agents);
        unsafe { clorus_release(f) };
    }
}
