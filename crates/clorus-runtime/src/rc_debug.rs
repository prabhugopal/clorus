//! Reference-count debugging, compiled in only with the `debug-rc` feature.
//!
//! Normal builds get empty inline hooks, so retain and release cost one
//! atomic operation each. With `debug-rc`:
//!
//! - every freed pointer is remembered, and releasing one again is reported
//!   with the first free's details and then aborts the process (a double
//!   free is a compiler or runtime bug, never something to tolerate);
//! - `CLORUS_DEBUG_RELEASE=1` logs every release and keeps first-free
//!   records; `CLORUS_DEBUG_RELEASE_BT=1` adds backtraces;
//! - `CLORUS_DEBUG_ALLOC_BT=1` records an allocation backtrace per value,
//!   and prints it for the values traced;
//! - `CLORUS_DEBUG_PTR=0x...` and/or `CLORUS_DEBUG_TAG=Vector` trace the
//!   allocations, retains and releases of matching values;
//! - `CLORUS_SAFE_VALUE=1` never frees, to keep a crashing program alive
//!   while investigating.
//!
//! Build with: `cargo build --release --workspace --features clorus-runtime/debug-rc`.
//! See docs/guides/DEBUGGING_MEMORY.md.

use crate::value::{Value, ValueTag};

#[cfg(not(feature = "debug-rc"))]
mod hooks {
    use super::*;

    #[inline(always)]
    pub(crate) fn on_alloc(_val: *mut Value, _tag: ValueTag) {}

    #[inline(always)]
    pub(crate) fn on_retain(_val: *mut Value) {}

    /// Whether the release may proceed.
    #[inline(always)]
    pub(crate) fn before_release(_val: *mut Value) -> bool {
        true
    }

    #[inline(always)]
    pub(crate) fn on_deallocate(_val: *mut Value) {}

    /// Not counted in a normal build.
    pub(crate) fn live_values() -> Option<i64> {
        None
    }
}

#[cfg(feature = "debug-rc")]
mod hooks {
    use super::*;
    use std::backtrace::Backtrace;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Settings {
        log_releases: bool,
        release_backtraces: bool,
        alloc_backtraces: bool,
        never_free: bool,
        trace_ptr: Option<usize>,
        trace_tag: Option<String>,
    }

    fn settings() -> &'static Settings {
        static SETTINGS: OnceLock<Settings> = OnceLock::new();
        SETTINGS.get_or_init(|| {
            let set = |name: &str| std::env::var(name).is_ok_and(|v| v != "0");
            Settings {
                log_releases: set("CLORUS_DEBUG_RELEASE"),
                release_backtraces: set("CLORUS_DEBUG_RELEASE_BT"),
                alloc_backtraces: set("CLORUS_DEBUG_ALLOC_BT"),
                never_free: set("CLORUS_SAFE_VALUE"),
                trace_ptr: std::env::var("CLORUS_DEBUG_PTR").ok().and_then(|s| parse_ptr(&s)),
                trace_tag: std::env::var("CLORUS_DEBUG_TAG").ok().filter(|s| !s.trim().is_empty()),
            }
        })
    }

    struct Record {
        seq: u64,
        tag: ValueTag,
        ts_ms: u128,
        backtrace: Option<String>,
    }

    #[derive(Default)]
    struct Tracker {
        /// Freed pointers, with how they were freed.
        freed: HashMap<usize, Record>,
        /// Live pointers' allocation records (only with alloc backtraces).
        allocated: HashMap<usize, Record>,
    }

    fn tracker() -> std::sync::MutexGuard<'static, Tracker> {
        static TRACKER: OnceLock<Mutex<Tracker>> = OnceLock::new();
        TRACKER
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn record(tag: ValueTag, backtrace: bool) -> Record {
        Record {
            seq: SEQ.fetch_add(1, Ordering::Relaxed),
            tag,
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            backtrace: backtrace.then(|| Backtrace::force_capture().to_string()),
        }
    }

    fn parse_ptr(s: &str) -> Option<usize> {
        let s = s.trim();
        match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(hex) => usize::from_str_radix(hex, 16).ok(),
            None => s.parse().ok(),
        }
    }

    fn traced(val: *mut Value) -> bool {
        let settings = settings();
        if settings.trace_ptr.is_none() && settings.trace_tag.is_none() {
            return false;
        }
        if settings.trace_ptr.is_some_and(|ptr| ptr != val as usize) {
            return false;
        }
        match &settings.trace_tag {
            Some(wanted) => {
                let tag = format!("{:?}", unsafe { crate::value::header_of(val).tag() });
                tag.eq_ignore_ascii_case(wanted.trim())
            }
            None => true,
        }
    }

    fn trace(event: &str, val: *mut Value) {
        if traced(val) {
            let (tag, rc) = unsafe { (crate::value::header_of(val).tag(), crate::value::header_of(val).refcount()) };
            eprintln!("[clorus] {event} ptr={val:p} tag={tag:?} rc={rc}");
            if settings().release_backtraces {
                eprintln!("[clorus] {event} backtrace:\n{}", Backtrace::force_capture());
            }
        }
    }

    /// Values allocated and not yet freed.
    static LIVE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

    pub(crate) fn live_values() -> Option<i64> {
        Some(LIVE.load(Ordering::SeqCst))
    }

    pub(crate) fn on_alloc(val: *mut Value, tag: ValueTag) {
        LIVE.fetch_add(1, Ordering::SeqCst);
        let mut tracker = tracker();
        // The allocator reused this address: it is live again.
        tracker.freed.remove(&(val as usize));
        if settings().alloc_backtraces {
            tracker.allocated.insert(val as usize, record(tag, true));
        }
        drop(tracker);
        trace("alloc", val);
        if settings().alloc_backtraces && traced(val) {
            eprintln!("[clorus] allocated at:\n{}", Backtrace::force_capture());
        }
    }

    pub(crate) fn on_retain(val: *mut Value) {
        trace("retain", val);
    }

    pub(crate) fn before_release(val: *mut Value) -> bool {
        if settings().never_free {
            return false;
        }
        {
            let tracker = tracker();
            if let Some(first) = tracker.freed.get(&(val as usize)) {
                eprintln!(
                    "[clorus] double free of {val:p}: first freed as {:?} (seq={} ts={}ms)",
                    first.tag, first.seq, first.ts_ms
                );
                if let Some(bt) = &first.backtrace {
                    eprintln!("[clorus] first free:\n{bt}");
                }
                eprintln!("[clorus] second free:\n{}", Backtrace::force_capture());
                std::process::abort();
            }
        }
        trace("release", val);
        if settings().log_releases {
            let (tag, rc) = unsafe { (crate::value::header_of(val).tag(), crate::value::header_of(val).refcount()) };
            eprintln!("[clorus] release ptr={val:p} tag={tag:?} rc_before={rc}");
        }
        true
    }

    pub(crate) fn on_deallocate(val: *mut Value) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        let tag = unsafe { crate::value::header_of(val).tag() };
        trace("deallocate", val);
        let mut tracker = tracker();
        tracker.allocated.remove(&(val as usize));
        let first_free = record(tag, settings().release_backtraces);
        tracker.freed.insert(val as usize, first_free);
    }
}

pub(crate) use hooks::{before_release, on_alloc, on_deallocate, on_retain};

/// How many values are allocated and not yet freed, in a `debug-rc` build;
/// nil otherwise. Tests use it to check that code leaves nothing behind.
#[no_mangle]
pub extern "C" fn clorus_debug_live_values() -> *mut Value {
    match hooks::live_values() {
        Some(count) => Value::long(count),
        None => Value::nil(),
    }
}
