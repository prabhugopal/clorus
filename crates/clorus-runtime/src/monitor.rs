//! `locking`, as Clojure's: the body runs holding the monitor of a value,
//! which one thread at a time may hold (the same thread again, nested).
//!
//! Java gives every object a monitor; here a value's monitor is made when
//! a thread first locks it and dropped when no thread holds or waits for
//! it. Values `identical?` share one (two equal keywords, longs or
//! characters, as Java's interned keywords and cached numbers do).

// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::value::{Value, ValueTag};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

/// What a monitor is known by: as `identical?` tells values apart.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Address(usize),
    Keyword(String),
    Long(i64),
    Char(char),
    Bool(bool),
}

unsafe fn key_of(val: *mut Value) -> Key {
    match crate::value::tag_of(val) {
        ValueTag::Keyword => Key::Keyword((*val).as_keyword().to_string()),
        ValueTag::Long => Key::Long(crate::value::long_of(val)),
        ValueTag::Char => Key::Char((*val).as_char()),
        ValueTag::Bool => Key::Bool((*val).as_bool()),
        _ => Key::Address(val as usize),
    }
}

#[derive(Default)]
struct Monitor {
    /// The thread holding it, and how many times over.
    held: Mutex<Option<(ThreadId, usize)>>,
    free: Condvar,
}

/// Each monitor in use, with how many threads hold or wait for it.
type Monitors = Mutex<HashMap<Key, (Arc<Monitor>, usize)>>;

fn monitors() -> &'static Monitors {
    static MONITORS: OnceLock<Monitors> = OnceLock::new();
    MONITORS.get_or_init(Default::default)
}

/// `(locking x body)`: `(f)` holding the monitor of `x`. Borrows both.
#[no_mangle]
pub extern "C" fn clorus_locking(x: *mut Value, f: *mut Value) -> *mut Value {
    unsafe {
        if x.is_null() || crate::value::tag_of(x) == ValueTag::Nil {
            return crate::error::raise(crate::error::Kind::Nil, "locking: can't lock nil");
        }
        let key = key_of(x);
        let monitor = {
            let mut all = monitors().lock().unwrap_or_else(|e| e.into_inner());
            let entry = all.entry(key.clone()).or_insert_with(|| (Arc::default(), 0));
            entry.1 += 1;
            entry.0.clone()
        };
        let me = std::thread::current().id();
        {
            let mut held = monitor.held.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match *held {
                    None => {
                        *held = Some((me, 1));
                        break;
                    }
                    Some((owner, ref mut depth)) if owner == me => {
                        *depth += 1;
                        break;
                    }
                    Some(_) => held = monitor.free.wait(held).unwrap_or_else(|e| e.into_inner()),
                }
            }
        }
        let result = crate::function::clorus_function_call(f, std::ptr::null(), 0);
        {
            let mut held = monitor.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, depth)) = held.as_mut() {
                *depth -= 1;
                if *depth == 0 {
                    *held = None;
                    monitor.free.notify_one();
                }
            }
        }
        let mut all = monitors().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = all.get_mut(&key) {
            entry.1 -= 1;
            if entry.1 == 0 {
                all.remove(&key);
            }
        }
        result
    }
}

/// How many processors there are, as Java's `availableProcessors`.
#[no_mangle]
pub extern "C" fn clorus_available_processors() -> *mut Value {
    Value::long(std::thread::available_parallelism().map_or(1, |n| n.get()) as i64)
}
