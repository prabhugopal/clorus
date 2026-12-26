//! Where an exception went (see docs/design/ERRORS.md): compiled code
//! records a frame in each function an exception comes out of, on its way
//! out only, and an exception nothing caught is reported with them.
//!
//! Frames are kept beside the exception's payload, as its metadata is, so
//! they stay with it when it is caught and thrown again, and are freed with
//! it. A frame is what the compiled code passes: pointers to the names it
//! emitted (which live as long as the program: modules are never unloaded)
//! and a line and column, so recording one builds no values.

use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::diagnostic::{call_width, Diagnostic, Mark};
use crate::value::{clorus_exception_payload, clorus_release, Value, ValueTag, HEADER_HAS_TRACE};

/// One place an exception passed: a function, and where in its source the
/// exception came out of it (the call that raised it, or its `throw`).
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub function: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
}

impl Frame {
    /// Whether the frame is in the standard library, not the program.
    fn is_library(&self) -> bool {
        matches!(self.function.split('.').next(), Some("clojure" | "clorus"))
    }

    /// The function as a trace shows it: a frame recorded outside any
    /// function (named for its namespace alone) is that file's top level.
    fn name(&self) -> String {
        if self.function.contains('/') {
            self.function.clone()
        } else {
            format!("top level of {}", self.function)
        }
    }

    fn place(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.column)
    }
}

/// A frame as compiled code records it.
#[derive(Clone, Copy, PartialEq)]
struct RawFrame {
    function: usize,
    file: usize,
    line: u32,
    column: u32,
}

impl RawFrame {
    fn frame(&self) -> Frame {
        let text = |p: usize| unsafe { CStr::from_ptr(p as *const c_char) }.to_string_lossy().into_owned();
        Frame { function: text(self.function), file: text(self.file), line: self.line as usize, column: self.column as usize }
    }
}

/// The frames of each payload that has some, by its address.
fn traces() -> MutexGuard<'static, HashMap<usize, Vec<RawFrame>>> {
    static TRACES: OnceLock<Mutex<HashMap<usize, Vec<RawFrame>>>> = OnceLock::new();
    TRACES.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Record that `exception` came out of `function` at `file:line:column`.
/// A thrown one (`thrown` is not 0) is recorded only when it has no frames
/// yet: thrown again after it was caught, it keeps the trace of where it
/// was first thrown, as Java's exceptions do. Only exceptions whose payload
/// is a map (`ex-info`'s, the runtime's) have a trace.
///
/// # Safety
/// `function` and `file` are NUL-terminated strings that outlive the
/// program's exceptions (constants the compiler emitted).
#[no_mangle]
pub unsafe extern "C" fn clorus_trace(
    exception: *mut Value,
    thrown: i32,
    function: *const c_char,
    file: *const c_char,
    line: i32,
    column: i32,
) {
    let payload = unsafe { clorus_exception_payload(exception) };
    if payload.is_null() || unsafe { crate::value::tag_of(payload) } != ValueTag::HashMap || function.is_null() || file.is_null() {
        return;
    }
    let frame = RawFrame {
        function: function as usize,
        file: file as usize,
        line: line.max(0) as u32,
        column: column.max(0) as u32,
    };
    (unsafe { crate::value::header_of(payload) }).set_flag(HEADER_HAS_TRACE);
    let mut traces = traces();
    let frames = traces.entry(payload as usize).or_default();
    if (thrown != 0 && !frames.is_empty()) || frames.last() == Some(&frame) {
        return;
    }
    frames.push(frame);
}

/// Drop the frames of `val`, which is being freed.
#[inline]
pub(crate) fn forget(val: *mut Value) {
    if unsafe { crate::value::header_of(val).has_flag(HEADER_HAS_TRACE) } {
        traces().remove(&(val as usize));
    }
}

/// The frames of the exception whose payload is `payload`, innermost first.
pub(crate) fn frames(payload: *mut Value) -> Vec<Frame> {
    if payload.is_null() || !unsafe { crate::value::header_of(payload).has_flag(HEADER_HAS_TRACE) } {
        return Vec::new();
    }
    let raw = traces().get(&(payload as usize)).cloned().unwrap_or_default();
    raw.iter().map(RawFrame::frame).collect()
}

/// `(__clorus_exception_trace e)`: the places the exception `e` (as
/// `catch` binds it, borrowed) passed, innermost first, as Clojure's
/// `Throwable->map` gives its stack: `[user/f invoke "user.clrs" 3]` for
/// each, the file by its name alone, as Java's stack elements have it. A
/// value that is not an exception is a cast error.
///
/// # Safety
///
/// `caught` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_exception_trace(caught: *mut Value) -> *mut Value {
    if !crate::error::is_exception_payload(caught) {
        return crate::error::cast(caught, "java.lang.Throwable");
    }
    let mut trace = crate::vector::clorus_vector_empty();
    for frame in frames(caught) {
        let parts = [
            Value::symbol(&frame.function),
            Value::symbol("invoke"),
            Value::string(std::path::Path::new(&frame.file).file_name().map_or(frame.file.as_str(), |n| n.to_str().unwrap_or(&frame.file))),
            Value::long(frame.line as i64),
        ];
        let mut element = crate::vector::clorus_vector_empty();
        for part in parts {
            let next = unsafe { crate::vector::clorus_vector_conj(element, part) };
            unsafe { clorus_release(part) };
            unsafe { clorus_release(element) };
            element = next;
        }
        let next = unsafe { crate::vector::clorus_vector_conj(trace, element) };
        unsafe { clorus_release(element) };
        unsafe { clorus_release(trace) };
        trace = next;
    }
    trace
}

/// `(__clorus_exception_report e)`: the report of `e`, an exception as
/// `catch` binds it (borrowed), as a string: as an uncaught one is shown.
/// clojure.test shows errors in tests with it.
///
/// # Safety
///
/// `caught` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_exception_report(caught: *mut Value) -> *mut Value {
    let exception = Value::exception(caught);
    let text = unsafe { report(exception) };
    unsafe { clorus_release(exception) };
    Value::string(&text)
}

/// The report of `exception`, which nothing caught: its message at the
/// place in the program it came from, the source there, its data and
/// causes, and the functions it passed through. Frames in the standard
/// library are counted, not listed, unless `CLORUS_BACKTRACE=full`.
/// What a report says an exception is: its message; for one with none
/// (a StackOverflowError), its class, as the JVM names it then; a value
/// thrown as it is, printed.
fn headline(payload: *mut Value) -> String {
    field(payload, "message").unwrap_or_else(|| match crate::error::payload_class(payload) {
        Some(class) => class.name.to_string(),
        None => printed(payload),
    })
}

/// The report of `exception`, one nothing caught: its message, notes on
/// its data and causes, and where it came from.
///
/// # Safety
///
/// `exception` is a live value, borrowed: see the [calling convention](crate#calling-convention).
pub unsafe fn report(exception: *mut Value) -> String {
    let payload = unsafe { clorus_exception_payload(exception) };
    // A compile error is shown where in the source it is, as compiling
    // showed it.
    if let Some(report) = field(payload, "report") {
        return report;
    }
    let full = std::env::var("CLORUS_BACKTRACE").is_ok_and(|v| v == "full");
    let frames = frames(payload);
    let message = headline(payload);
    let mut notes = Vec::new();
    if let Some(data) = field_printed(payload, "data") {
        notes.push(format!("data: {data}"));
    }
    let mut cause = field_value(payload, "cause");
    while let Some(value) = cause {
        notes.push(format!("caused by: {}", headline(value)));
        let next = field_value(value, "cause");
        unsafe { clorus_release(value) };
        cause = next;
    }
    let at = frames.iter().position(|f| !f.is_library()).or((!frames.is_empty()).then_some(0));
    if let Some(trace) = trace_line(&frames, at, full) {
        notes.push(trace);
    }
    let Some(top) = at.map(|i| &frames[i]) else {
        let mut out = format!("error: {message}");
        for note in notes {
            out.push_str(&format!("\n  = {note}"));
        }
        return out;
    };
    let source = std::fs::read_to_string(&top.file).ok();
    let width = source
        .as_deref()
        .and_then(|s| s.lines().nth(top.line.saturating_sub(1)))
        .map_or(1, |line| call_width(line, top.column));
    let mark = Mark { line: top.line, column: top.column, width, label: None };
    Diagnostic { message, file: top.file.clone(), mark, form_line: top.line, notes, help: Vec::new() }
        .render(source.as_deref())
}

/// `in f ← g (file:line:column) ← ...`: the frame at `at` (whose place the
/// report shows) and the ones it was called from, the library's counted.
fn trace_line(frames: &[Frame], at: Option<usize>, full: bool) -> Option<String> {
    let at = at?;
    let shown = if full { 0 } else { at };
    let mut parts = Vec::new();
    let mut hidden = 0;
    for (i, frame) in frames.iter().enumerate().skip(shown) {
        if !full && i != at && frame.is_library() {
            hidden += 1;
            continue;
        }
        if hidden > 0 {
            parts.push(format!("… {hidden} in the standard library"));
            hidden = 0;
        }
        parts.push(if i == at && !full { frame.name() } else { format!("{} ({})", frame.name(), frame.place()) });
    }
    (parts.len() > 1 || full).then(|| format!("in {}", parts.join(" ← ")))
}

/// The string at `key` of the map `map`, when it is one.
fn field(map: *mut Value, key: &str) -> Option<String> {
    let value = field_value(map, key)?;
    let text = unsafe { (crate::value::tag_of(value) == ValueTag::String).then(|| (*value).as_string().to_string()) };
    unsafe { clorus_release(value) };
    text
}

/// The value at `key` of the map `map`, printed, when there is one.
fn field_printed(map: *mut Value, key: &str) -> Option<String> {
    let value = field_value(map, key)?;
    let text = printed(value);
    unsafe { clorus_release(value) };
    Some(text)
}

/// The value at `key` of the map `map`, owned; None for nil or no map.
fn field_value(map: *mut Value, key: &str) -> Option<*mut Value> {
    if map.is_null() || unsafe { crate::value::tag_of(map) } != ValueTag::HashMap {
        return None;
    }
    let key = Value::keyword(key);
    let value = unsafe { crate::map::clorus_map_get(map, key) };
    unsafe { clorus_release(key) };
    if value.is_null() || unsafe { crate::value::tag_of(value) } == ValueTag::Nil {
        unsafe { clorus_release(value) };
        return None;
    }
    Some(value)
}

/// `value` as `pr-str` prints it.
fn printed(value: *mut Value) -> String {
    let rendered = unsafe { crate::string::clorus_pr_str(value) };
    if rendered.is_null() {
        return "nil".to_string();
    }
    let text = unsafe { (*rendered).as_string().to_string() };
    unsafe { clorus_release(rendered) };
    text
}
