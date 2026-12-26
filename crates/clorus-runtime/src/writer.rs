//! Writers, as Clojure's `*out*` and `*err*` are: where printing goes.
//!
//! `*out*` and `*err*` are dynamic vars in clojure.core holding writer
//! values: stdout, stderr, or a string writer collecting text (what
//! `with-out-str` binds). Every print function writes through
//! [`write_out`], to whatever `*out*` is on the calling thread, so binding
//! `*out*` captures all of them, compiled `print` and `println` included.
//! A string writer reads back with `str`, as Java's StringWriter does.

// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::value::{Value, ValueTag};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

pub enum Writer {
    Stdout,
    Stderr,
    /// Text written so far.
    Buffer(Mutex<String>),
    /// A file, None once closed.
    File(Mutex<Option<std::io::BufWriter<std::fs::File>>>),
}

impl Writer {
    pub(crate) fn write(&self, text: &str) {
        match self {
            Writer::Stdout => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(text.as_bytes());
                let _ = out.flush();
            }
            Writer::Stderr => {
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(text.as_bytes());
                let _ = err.flush();
            }
            Writer::Buffer(text_so_far) => text_so_far.lock().unwrap_or_else(|e| e.into_inner()).push_str(text),
            Writer::File(file) => {
                if let Some(file) = file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    let _ = file.write_all(text.as_bytes());
                }
            }
        }
    }

    /// Whether it was closed: writing to it is an error, as Java's.
    pub(crate) fn is_closed(&self) -> bool {
        matches!(self, Writer::File(file) if file.lock().unwrap_or_else(|e| e.into_inner()).is_none())
    }

    /// Flushes and closes it; a closed writer stays closed. Only a file
    /// writer is closed: stdout, stderr and a string writer are flushed.
    pub(crate) fn close(&self) {
        match self {
            Writer::File(file) => {
                if let Some(mut file) = file.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = file.flush();
                }
            }
            _ => self.flush(),
        }
    }

    pub(crate) fn flush(&self) {
        match self {
            Writer::Stdout => {
                let _ = std::io::stdout().flush();
            }
            Writer::Stderr => {
                let _ = std::io::stderr().flush();
            }
            Writer::Buffer(_) => {}
            Writer::File(file) => {
                if let Some(file) = file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    let _ = file.flush();
                }
            }
        }
    }

    /// The Java class Clojure's writer would be.
    pub(crate) fn class_name(&self) -> &'static str {
        match self {
            Writer::Stdout | Writer::Stderr => "java.io.PrintWriter",
            Writer::Buffer(_) => "java.io.StringWriter",
            Writer::File(_) => "java.io.BufferedWriter",
        }
    }

    /// What `str` gives: a string writer's text, else its identity.
    pub(crate) fn text(&self) -> Option<String> {
        match self {
            Writer::Buffer(text) => Some(text.lock().unwrap_or_else(|e| e.into_inner()).clone()),
            _ => None,
        }
    }
}

fn writer_value(writer: Writer) -> *mut Value {
    Value::from_ptr(ValueTag::Writer, Arc::into_raw(Arc::new(writer)) as *mut u8)
}

/// Free a Writer value's reference to its writer.
pub(crate) unsafe fn release_writer_value(val: *mut Value) {
    drop(Arc::from_raw((*val).as_ptr() as *const Writer));
}

/// The writer a Writer value is, borrowed.
pub(crate) unsafe fn writer_of<'a>(val: *mut Value) -> Option<&'a Writer> {
    (!val.is_null() && crate::value::tag_of(val) == ValueTag::Writer).then(|| &*((*val).as_ptr() as *const Writer))
}

/// The var `clojure.core/name` once core has defined it.
fn core_var(cache: &OnceLock<usize>, name: &str) -> Option<*mut crate::var::Var> {
    if let Some(var) = cache.get() {
        return Some(*var as *mut crate::var::Var);
    }
    let value = crate::namespace::find_var(&format!("clojure.core/{name}"))?;
    let var = crate::var::clorus_value_as_var(value);
    (!var.is_null()).then(|| *cache.get_or_init(|| var as usize) as *mut crate::var::Var)
}

/// Do `f` to the writer `*out*` (or `*err*`) is on this thread (stdout,
/// stderr until core defines it). When it is bound to a writer of the
/// program's own instead, a type or proxy with `write` and `flush`
/// methods (as Clojure's are Java Writers), call its `method` with
/// `text`. Nil, or the exception the method threw.
fn current(
    cache: &OnceLock<usize>,
    name: &str,
    default: &'static Writer,
    f: impl FnOnce(&Writer),
    method: &str,
    text: Option<&str>,
) -> *mut Value {
    if let Some(var) = core_var(cache, name) {
        let value = crate::var::clorus_var_get(var);
        if let Some(writer) = unsafe { writer_of(value) } {
            f(writer);
            crate::value::clorus_release(value);
            return Value::nil();
        }
        if unsafe { crate::protocols::type_info(value) }.is_some() {
            let args: Vec<*mut Value> = text.map(Value::string).into_iter().collect();
            let result = unsafe { crate::method::call(value, method, &args) };
            args.into_iter().for_each(|arg| crate::value::clorus_release(arg));
            crate::value::clorus_release(value);
            if crate::value::clorus_is_exception(result) {
                return result;
            }
            crate::value::clorus_release(result);
            return Value::nil();
        }
        if !value.is_null() {
            crate::value::clorus_release(value);
        }
    }
    f(default);
    Value::nil()
}

static OUT: OnceLock<usize> = OnceLock::new();
static ERR: OnceLock<usize> = OnceLock::new();

/// Write `text` to `*out*`: nil, or the exception its writer threw.
pub(crate) fn write_out(text: &str) -> *mut Value {
    current(&OUT, "*out*", &Writer::Stdout, |w| w.write(text), "write", Some(text))
}

/// Write `text` to `*err*`: nil, or the exception its writer threw.
pub(crate) fn write_err(text: &str) -> *mut Value {
    current(&ERR, "*err*", &Writer::Stderr, |w| w.write(text), "write", Some(text))
}

/// Flush `*out*`: nil, or the exception its writer threw.
pub(crate) fn flush_out() -> *mut Value {
    current(&OUT, "*out*", &Writer::Stdout, Writer::flush, "flush", None)
}

/// A writer to stdout.
#[no_mangle]
pub extern "C" fn clorus_stdout_writer() -> *mut Value {
    writer_value(Writer::Stdout)
}

/// A writer to stderr.
#[no_mangle]
pub extern "C" fn clorus_stderr_writer() -> *mut Value {
    writer_value(Writer::Stderr)
}

/// A writer to the file at `path` (a string), as `clojure.java.io/writer`
/// opens one: from its start, or at its end when `append` is true; a
/// FileNotFoundException when it cannot be opened. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_file_writer(path: *mut Value, append: *mut Value) -> *mut Value {
    unsafe {
        let Some(path) = crate::host::string_arg(path) else {
            return crate::error::expected_but(path, "a file path");
        };
        let append = crate::value::clorus_is_truthy(append) != 0;
        let opened = std::fs::OpenOptions::new().write(true).create(true).append(append).truncate(!append).open(path);
        match opened {
            Ok(file) => writer_value(Writer::File(Mutex::new(Some(std::io::BufWriter::new(file))))),
            Err(e) => crate::file::not_found(path, &e),
        }
    }
}

/// A new string writer: what is written to it reads back with `str`.
#[no_mangle]
pub extern "C" fn clorus_string_writer() -> *mut Value {
    writer_value(Writer::Buffer(Mutex::new(String::new())))
}
