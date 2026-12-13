/// I/O support for Clorus runtime
///
/// Provides print, println, and other I/O functions

use crate::value::Value;
use std::io::{self, Write};

/// Convert a Value* to a Rust String for display.
///
/// This used to be a second, separate implementation duplicating
/// crate::string::value_to_rust_string, except it was missing List and
/// HashSet entirely (falling through to a generic "#<Tag>") and had
/// HashMap literally stubbed as "{...}" -- so println/print never
/// actually showed the contents of a map, set, or list, silently, this
/// whole time. Delegating to the one correct, already-complete
/// implementation instead of maintaining a second copy that can drift
/// out of sync with it again.
unsafe fn value_to_display_string(val: *mut Value) -> String {
    crate::string::value_to_rust_string(val)
}

/// Print a value to stdout without a newline
/// Returns nil
#[no_mangle]
pub extern "C" fn clorus_print(val: *mut Value) -> *mut Value {
    unsafe {
        let s = value_to_display_string(val);
        print!("{}", s);
        io::stdout().flush().unwrap_or(());
        Value::nil()
    }
}

/// Print a value to stdout with a newline
/// Returns nil
#[no_mangle]
pub extern "C" fn clorus_println(val: *mut Value) -> *mut Value {
    unsafe {
        let s = value_to_display_string(val);
        println!("{}", s);
        Value::nil()
    }
}

/// Print multiple values with spaces between them and a newline (variadic)
/// Takes a vector of values
#[no_mangle]
pub extern "C" fn clorus_println_variadic(args: *mut Value) -> *mut Value {
    unsafe {
        if args.is_null() {
            println!();
            return Value::nil();
        }

        // Get vector count
        let count = crate::collections::clorus_count(args);

        for i in 0..count {
            if i > 0 {
                print!(" ");
            }
            let idx_fn = std::mem::transmute::<_, extern "C" fn(*mut Value, i64) -> *mut Value>(
                crate::collections::clorus_nth as *const ()
            );
            let val = idx_fn(args, i as i64);
            let s = value_to_display_string(val);
            print!("{}", s);
        }
        println!();
        Value::nil()
    }
}

/// Print multiple values with spaces between them, no newline
/// Takes a vector of values
#[no_mangle]
pub extern "C" fn clorus_pr(args: *mut Value) -> *mut Value {
    unsafe {
        if args.is_null() {
            return Value::nil();
        }

        // Get vector count
        let count = crate::collections::clorus_count(args);

        for i in 0..count {
            if i > 0 {
                print!(" ");
            }

            // Get element at index i
            let elem = crate::collections::clorus_nth(args, i);

            // Print readable representation (with quotes for strings, etc.)
            let s_val = crate::string::clorus_pr_str(elem);
            if !s_val.is_null() {
                // Extract string from Value*
                let rust_str = value_to_display_string(s_val);
                print!("{}", rust_str);
                crate::value::clorus_release(s_val);
            }
        }

        io::stdout().flush().unwrap_or(());
        Value::nil()
    }
}

/// Print multiple values with spaces between them, with newline
/// Takes a vector of values
#[no_mangle]
pub extern "C" fn clorus_prn(args: *mut Value) -> *mut Value {
    clorus_pr(args);
    println!();
    Value::nil()
}

/// Read a line from stdin
/// Returns a string Value
#[no_mangle]
pub extern "C" fn clorus_read_line() -> *mut Value {
    let mut input = String::new();
    match io::stdin().read_line(&mut input) {
        Ok(_) => {
            // Remove trailing newline
            if input.ends_with('\n') {
                input.pop();
                if input.ends_with('\r') {
                    input.pop();
                }
            }

            // Create a C string
            let c_str = std::ffi::CString::new(input).unwrap_or_default();
            crate::string::clorus_string(c_str.as_ptr())
        }
        Err(_) => Value::nil(),
    }
}

/// Flush stdout
#[no_mangle]
pub extern "C" fn clorus_flush() -> *mut Value {
    io::stdout().flush().unwrap_or(());
    Value::nil()
}

/// Print to stderr with newline
#[no_mangle]
pub extern "C" fn clorus_eprintln(val: *mut Value) -> *mut Value {
    unsafe {
        let s = value_to_display_string(val);
        eprintln!("{}", s);
        Value::nil()
    }
}

/// Print a single value to stdout with "=> " prefix and newline
/// Used by compiler for printing results
#[no_mangle]
pub extern "C" fn clorus_print_value(val: *mut Value) -> *mut Value {
    unsafe {
        let s = value_to_display_string(val);
        println!("=> {}", s);
        Value::nil()
    }
}

/// Raise `message` as a Clorus runtime exception value.
fn io_exception(message: String) -> *mut Value {
    crate::value::runtime_error(&message, Value::nil())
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
        let text = value_to_display_string(content);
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
