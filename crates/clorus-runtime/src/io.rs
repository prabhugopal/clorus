/// I/O support for Clorus runtime
///
/// Provides print, println, and other I/O functions

use crate::value::Value;
use std::io::{self, Write};

/// Write the items of `args` (any sequential collection, or nil) separated
/// by spaces, each in `mode`, as Clojure's `pr` and `print` do.
/// An exception a `print-method` method threw is the error.
pub(crate) unsafe fn join_printed(args: *mut Value, mode: crate::string::PrintMode) -> Result<String, *mut Value> {
    let mut out = String::new();
    if args.is_null() {
        return Ok(out);
    }
    let count = crate::collections::clorus_count(args);
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        let item = crate::collections::clorus_nth(args, i);
        let printed = crate::printer::print(item, mode);
        crate::value::clorus_release(item);
        out.push_str(&printed?);
    }
    Ok(out)
}

/// `text` to `*out*` (and a newline), or the exception printing threw.
fn write_printed(text: Result<String, *mut Value>, newline: bool) -> *mut Value {
    match text {
        Ok(text) => write_stdout(&text, newline),
        Err(exception) => exception,
    }
}

/// `text` as a string Value, or the exception printing threw.
fn printed_string(text: Result<String, *mut Value>) -> *mut Value {
    match text {
        Ok(text) => Value::string(&text),
        Err(exception) => exception,
    }
}

/// Write `text` (and a newline) to `*out*`.
fn write_stdout(text: &str, newline: bool) -> *mut Value {
    if newline {
        crate::writer::write_out(&format!("{text}\n"));
    } else {
        crate::writer::write_out(text);
    }
    Value::nil()
}

/// `(print x)`: x in display form, no newline.
/// Nanoseconds on a monotonic clock, from an arbitrary origin: for
/// measuring elapsed time, as the JVM's `System/nanoTime`.
/// `(Thread/sleep ms)`: this thread waits `ms` milliseconds (borrowed).
#[no_mangle]
pub extern "C" fn clorus_sleep(ms: *mut Value) -> *mut Value {
    unsafe {
        let ms = match ms.as_ref().map(|m| m.tag()) {
            Some(crate::value::ValueTag::Long) => (*ms).as_long() as f64,
            Some(crate::value::ValueTag::Double) => (*ms).as_double(),
            _ => return crate::error::cast(ms, "java.lang.Number"),
        };
        if ms < 0.0 {
            return crate::error::raise(crate::error::Kind::IllegalArgument, "timeout value is negative");
        }
        std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1000.0));
        Value::nil()
    }
}

/// `(System/currentTimeMillis)`: milliseconds since the Unix epoch.
#[no_mangle]
pub extern "C" fn clorus_current_time_millis() -> *mut Value {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Value::long(since.as_millis() as i64)
}

#[no_mangle]
pub extern "C" fn clorus_nano_time() -> *mut Value {
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let origin = *ORIGIN.get_or_init(std::time::Instant::now);
    Value::long(origin.elapsed().as_nanos() as i64)
}

#[no_mangle]
pub extern "C" fn clorus_print(val: *mut Value) -> *mut Value {
    unsafe { write_printed(crate::printer::print(val, crate::string::PrintMode::Display), false) }
}

/// `(println x)`: x in display form, then a newline.
#[no_mangle]
pub extern "C" fn clorus_println(val: *mut Value) -> *mut Value {
    unsafe { write_printed(crate::printer::print(val, crate::string::PrintMode::Display), true) }
}

/// `(print a b ...)` with the arguments in a vector (nil for none).
#[no_mangle]
pub extern "C" fn clorus_print_variadic(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Display), false) }
}

/// `(println a b ...)` with the arguments in a vector (nil for none).
#[no_mangle]
pub extern "C" fn clorus_println_variadic(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Display), true) }
}

/// `(pr a b ...)`: readable forms separated by spaces, no newline.
#[no_mangle]
pub extern "C" fn clorus_pr(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Readable), false) }
}

/// `(prn a b ...)`: as `pr`, then a newline.
#[no_mangle]
pub extern "C" fn clorus_prn(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Readable), true) }
}

/// `(pr-str a b ...)` without the newline handling: the readable forms of
/// `args` joined by spaces, as a string.
#[no_mangle]
pub extern "C" fn clorus_pr_str_args(args: *mut Value) -> *mut Value {
    unsafe { printed_string(join_printed(args, crate::string::PrintMode::Readable)) }
}

/// `(print-str a b ...)`: the display forms of `args` joined by spaces.
#[no_mangle]
pub extern "C" fn clorus_print_str_args(args: *mut Value) -> *mut Value {
    unsafe { printed_string(join_printed(args, crate::string::PrintMode::Display)) }
}

/// Flush stdout
#[no_mangle]
pub extern "C" fn clorus_flush() -> *mut Value {
    crate::writer::flush_out();
    Value::nil()
}

/// Print to stderr with newline
#[no_mangle]
pub extern "C" fn clorus_eprintln(val: *mut Value) -> *mut Value {
    unsafe {
        match crate::printer::print(val, crate::string::PrintMode::Display) {
            Ok(s) => {
                crate::writer::write_err(&format!("{s}\n"));
                Value::nil()
            }
            Err(exception) => exception,
        }
    }
}

/// Print a program's result, readably as a REPL does: `=> ` and its `pr`
/// form. Borrows `val`.
#[no_mangle]
pub extern "C" fn clorus_print_value(val: *mut Value) -> *mut Value {
    unsafe {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "=> {}", crate::string::print_value(val, crate::string::PrintMode::Readable));
        let _ = stdout.flush();
        Value::nil()
    }
}

/// Raise `message` as a Clorus runtime exception value.
fn io_exception(message: String) -> *mut Value {
    crate::error::raise(crate::error::Kind::Io, &message)
}

/// Borrow the text of a String argument, or describe why it is not one.
unsafe fn string_arg<'a>(op: &str, value: *mut Value) -> Result<&'a str, String> {
    if value.is_null() || (*value).header().tag() != crate::value::ValueTag::String {
        return Err(format!("{op}: path must be a string"));
    }
    Ok((*value).as_string())
}

/// `(slurp path)`: the whole file as a string. Failures are exceptions
/// carrying the OS error, as in Clojure.
#[no_mangle]
pub extern "C" fn clorus_slurp(path: *mut Value) -> *mut Value {
    unsafe {
        let path = match string_arg("slurp", path) {
            Ok(path) => path,
            Err(message) => return io_exception(message),
        };
        match std::fs::read_to_string(path) {
            Ok(content) => Value::string(&content),
            Err(error) => io_exception(format!("slurp {path}: {error}")),
        }
    }
}

/// `(spit path content)`: write the display form of `content` to `path`,
/// replacing the file. Returns nil.
#[no_mangle]
pub extern "C" fn clorus_spit(path: *mut Value, content: *mut Value) -> *mut Value {
    unsafe {
        let path = match string_arg("spit", path) {
            Ok(path) => path,
            Err(message) => return io_exception(message),
        };
        // As Clojure: spit writes (str content).
        let text = crate::string::value_to_rust_string(content);
        match std::fs::write(path, text) {
            Ok(()) => Value::nil(),
            Err(error) => io_exception(format!("spit {path}: {error}")),
        }
    }
}

/// The program's command-line arguments after the executable name, as a
/// vector of strings: what `-main` is applied to. Arguments that are not
/// valid UTF-8 are converted lossily.
///
/// # Safety
/// `argv` must point to `argc` valid NUL-terminated strings, as passed to a
/// C `main`.
#[no_mangle]
pub unsafe extern "C" fn clorus_command_line_args(
    argc: i32,
    argv: *const *const std::os::raw::c_char,
) -> *mut Value {
    let mut args = crate::vector::clorus_vector_empty();
    for index in 1..argc.max(0) as usize {
        let arg = std::ffi::CStr::from_ptr(*argv.add(index)).to_string_lossy();
        args = crate::vector::clorus_vector_conj(args, Value::string(&arg));
    }
    args
}
