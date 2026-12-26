//! `System`'s environment, properties and exit, as Java's: the parts of
//! `java.lang.System` Clojure programs call (`System/getenv`,
//! `System/getProperty`, `System/exit`).

// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::host::string_arg;
use crate::value::{clorus_release, Value};

/// `(System/getenv)`: the environment as a map of strings to strings;
/// `(System/getenv name)`: that variable's value, or nil. `name` nil for
/// the first. Borrows its argument.
#[no_mangle]
pub extern "C" fn clorus_getenv(name: *mut Value) -> *mut Value {
    unsafe {
        if name.is_null() || crate::value::tag_of(name) == crate::value::ValueTag::Nil {
            let mut map = crate::map::clorus_map_empty();
            for (key, value) in std::env::vars_os() {
                let (Some(key), Some(value)) = (key.to_str(), value.to_str()) else { continue };
                let (k, v) = (Value::string(key), Value::string(value));
                let next = crate::map::clorus_map_assoc(map, k, v);
                for owned in [map, k, v] {
                    clorus_release(owned);
                }
                map = next;
            }
            return map;
        }
        let Some(name) = string_arg(name) else {
            return crate::error::cast(name, "java.lang.String");
        };
        std::env::var(name).map_or_else(|_| Value::nil(), |value| Value::string(&value))
    }
}

/// `(System/getProperty key)`: the system property `key` among those a
/// Clorus program has (the platform's, the user's and the working
/// directory's), or nil. Borrows its argument.
#[no_mangle]
pub extern "C" fn clorus_system_property(key: *mut Value) -> *mut Value {
    unsafe {
        let Some(key) = string_arg(key) else {
            return crate::error::cast(key, "java.lang.String");
        };
        let path = |p: Option<std::path::PathBuf>| p.and_then(|p| p.to_str().map(str::to_string));
        let value = match key {
            "line.separator" => Some(if cfg!(windows) { "\r\n" } else { "\n" }.to_string()),
            "file.separator" => Some(std::path::MAIN_SEPARATOR.to_string()),
            "path.separator" => Some(if cfg!(windows) { ";" } else { ":" }.to_string()),
            "os.name" => Some(
                match std::env::consts::OS {
                    "macos" => "Mac OS X",
                    "linux" => "Linux",
                    "windows" => "Windows",
                    other => other,
                }
                .to_string(),
            ),
            "os.arch" => Some(
                match std::env::consts::ARCH {
                    "x86_64" => "amd64",
                    other => other,
                }
                .to_string(),
            ),
            "user.dir" => path(std::env::current_dir().ok()),
            "user.home" => std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok(),
            "user.name" => std::env::var("USER").or_else(|_| std::env::var("USERNAME")).ok(),
            "java.io.tmpdir" => path(Some(std::env::temp_dir())),
            _ => None,
        };
        value.map_or_else(Value::nil, |v| Value::string(&v))
    }
}

/// `(System/exit status)`: flush `*out*` and end the program with `status`.
#[no_mangle]
pub extern "C" fn clorus_exit(status: *mut Value) -> *mut Value {
    unsafe {
        let Some(code) = crate::host::int_arg(status) else {
            return crate::error::cast(status, "java.lang.Number");
        };
        clorus_release(crate::writer::flush_out());
        std::process::exit(code as i32)
    }
}

/// `(System/identityHashCode x)`: the hash of `x`'s identity, as Object's
/// hashCode is (0 for nil). Borrows its argument.
#[no_mangle]
pub extern "C" fn clorus_identity_hash_code(x: *mut Value) -> *mut Value {
    unsafe {
        if x.is_null() || crate::value::tag_of(x) == crate::value::ValueTag::Nil {
            return Value::long(0);
        }
        Value::long(crate::hash::identity_hash((*x).as_ptr()) as i64)
    }
}
