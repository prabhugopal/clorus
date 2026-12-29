//! I/O support for Clorus runtime
//!
//! Provides print, println, and other I/O functions

use crate::value::Value;

/// Write the items of `args` (any sequential collection, or nil) separated
/// by spaces, each in `mode`, as Clojure's `pr` and `print` do.
/// An exception a `print-method` method threw is the error.
pub(crate) unsafe fn join_printed(args: *mut Value, mode: crate::string::PrintMode) -> Result<String, *mut Value> {
    let mut out = String::new();
    if args.is_null() {
        return Ok(out);
    }
    let count = unsafe { crate::collections::clorus_count(args) };
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        let item = crate::collections::clorus_nth(args, i);
        let printed = unsafe { crate::printer::print(item, mode) };
        unsafe { crate::value::clorus_release(item) };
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

/// Write `text` (and a newline) to `*out*`: nil, or the exception its
/// writer threw.
fn write_stdout(text: &str, newline: bool) -> *mut Value {
    if newline {
        crate::writer::write_out(&format!("{text}\n"))
    } else {
        crate::writer::write_out(text)
    }
}

/// `(Thread/sleep ms)`: this thread waits `ms` milliseconds (borrowed).
///
/// # Safety
///
/// `ms` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sleep(ms: *mut Value) -> *mut Value {
    let ms = match (!ms.is_null()).then(|| unsafe { crate::value::tag_of(ms) }) {
        Some(crate::value::ValueTag::Long) => (unsafe { crate::value::long_of(ms) }) as f64,
        Some(crate::value::ValueTag::Double) => unsafe { (*ms).as_double() },
        _ => return crate::error::cast(ms, "java.lang.Number"),
    };
    if ms < 0.0 {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "timeout value is negative");
    }
    std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1000.0));
    Value::nil()
}

/// `(System/currentTimeMillis)`: milliseconds since the Unix epoch.
#[no_mangle]
pub extern "C" fn clorus_current_time_millis() -> *mut Value {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Value::long(since.as_millis() as i64)
}

/// `(System/nanoTime)`: nanoseconds on a monotonic clock, for measuring
/// elapsed time. As the JVM's, it is the system's monotonic clock, which
/// counts from an arbitrary origin (on Unix, boot), so a first reading is
/// not 0.
#[no_mangle]
pub extern "C" fn clorus_nano_time() -> *mut Value {
    Value::long(monotonic_nanos())
}

#[cfg(unix)]
fn monotonic_nanos() -> i64 {
    // `struct timespec` on the 64-bit platforms Clorus runs on, where
    // `time_t` and `long` are both 64 bits.
    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }
    #[cfg(target_os = "macos")]
    const CLOCK_MONOTONIC: std::ffi::c_int = 6;
    #[cfg(not(target_os = "macos"))]
    const CLOCK_MONOTONIC: std::ffi::c_int = 1;
    extern "C" {
        fn clock_gettime(clock: std::ffi::c_int, time: *mut Timespec) -> std::ffi::c_int;
    }
    let mut time = Timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut time) } != 0 {
        return elapsed_nanos();
    }
    time.tv_sec.wrapping_mul(1_000_000_000).wrapping_add(time.tv_nsec)
}

#[cfg(windows)]
fn monotonic_nanos() -> i64 {
    extern "system" {
        fn QueryPerformanceCounter(count: *mut i64) -> i32;
        fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
    }
    let (mut count, mut frequency) = (0i64, 0i64);
    if unsafe { QueryPerformanceCounter(&mut count) } == 0 || unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
        return elapsed_nanos();
    }
    ((count as i128 * 1_000_000_000) / frequency as i128) as i64
}

#[cfg(not(any(unix, windows)))]
fn monotonic_nanos() -> i64 {
    elapsed_nanos()
}

/// Where the system's clock cannot be read: nanoseconds since this clock
/// was first read, plus a second, so no reading is 0.
#[allow(dead_code)]
fn elapsed_nanos() -> i64 {
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let origin = *ORIGIN.get_or_init(std::time::Instant::now);
    1_000_000_000 + origin.elapsed().as_nanos() as i64
}

/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_print(val: *mut Value) -> *mut Value {
    unsafe { write_printed(crate::printer::print(val, crate::string::PrintMode::Display), false) }
}

/// `(println x)`: x in display form, then a newline.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_println(val: *mut Value) -> *mut Value {
    unsafe { write_printed(crate::printer::print(val, crate::string::PrintMode::Display), true) }
}

/// `(print a b ...)` with the arguments in a vector (nil for none).
///
/// # Safety
///
/// `args` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_print_variadic(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Display), false) }
}

/// `(println a b ...)` with the arguments in a vector (nil for none).
///
/// # Safety
///
/// `args` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_println_variadic(args: *mut Value) -> *mut Value {
    unsafe { write_printed(join_printed(args, crate::string::PrintMode::Display), true) }
}

/// `(pr-str a b ...)` without the newline handling: the readable forms of
/// `args` joined by spaces, as a string.
///
/// # Safety
///
/// `args` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_pr_str_args(args: *mut Value) -> *mut Value {
    unsafe { printed_string(join_printed(args, crate::string::PrintMode::Readable)) }
}

/// `(print-str a b ...)`: the display forms of `args` joined by spaces.
///
/// # Safety
///
/// `args` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_print_str_args(args: *mut Value) -> *mut Value {
    unsafe { printed_string(join_printed(args, crate::string::PrintMode::Display)) }
}

/// Flush stdout
#[no_mangle]
pub extern "C" fn clorus_flush() -> *mut Value {
    crate::writer::flush_out()
}

/// `(slurp path)`'s work for a file: the whole text of the file at `path`
/// (a string); a FileNotFoundException when it cannot be read, as Java's.
/// Borrows `path`.
///
/// # Safety
///
/// `path` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_slurp(path: *mut Value) -> *mut Value {
    unsafe {
        let Some(path) = crate::host::string_arg(path) else {
            return crate::error::expected_but(path, "a file path");
        };
        match std::fs::read_to_string(path) {
            Ok(content) => Value::string(&content),
            Err(error) => crate::file::not_found(path, &error),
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
        let arg = unsafe { std::ffi::CStr::from_ptr(*argv.add(index)) }.to_string_lossy();
        args = unsafe { crate::vector::clorus_vector_conj(args, Value::string(&arg)) };
    }
    args
}
