//! `(.method target args*)`, Clojure's method call: the method of that name
//! the target's type implements (a `deftype`'s, record's or `reify`'s
//! method of a protocol or interface), else one of the methods the
//! runtime's own values have as their Java classes do (a writer's `write`,
//! `toString` of anything, an exception's `getMessage`). Clorus has no Java
//! classes: these are the methods Clojure code calls on the values it
//! prints to, closes and catches.

// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::error::{self, Kind};
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// `(.name target args…)`: `name` a string, `args` a vector of the other
/// arguments. Borrows its arguments; the result is owned.
#[no_mangle]
pub extern "C" fn clorus_method_call(target: *mut Value, name: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let name = (*name).as_string().to_string();
        let args: Vec<*mut Value> =
            (0..crate::collections::clorus_count(args)).map(|i| crate::collections::clorus_nth(args, i)).collect();
        let result = call(target, &name, &args);
        args.into_iter().for_each(|arg| clorus_release(arg));
        result
    }
}

/// What follows a method's name in a Rust method call of its own (`new#…`,
/// whose closures' values the bridge gives Rust types): the call's own
/// adapter on a Rust value, the method `new` on any other.
const OWN_CALL: char = '#';

/// `(.name target args…)`, the arguments borrowed; the result owned.
pub(crate) unsafe fn call(target: *mut Value, own: &str, args: &[*mut Value]) -> *mut Value {
    let name = own.split(OWN_CALL).next().unwrap_or(own);
    if target.is_null() || crate::value::tag_of(target) == ValueTag::Nil {
        return error::raise(Kind::Nil, &format!("can't call .{name} on nil"));
    }
    // A Rust value's, by the call's own name first.
    if own != name {
        if let Some(result) = crate::host::host_of(target).and_then(|object| object.method(target, own, args)) {
            return result;
        }
    }
    if let Some(method) = crate::protocols::method_named(target, name) {
        let all: Vec<*mut Value> = std::iter::once(target).chain(args.iter().copied()).collect();
        let result = crate::function::clorus_function_call(method, all.as_ptr(), all.len() as i32);
        clorus_release(method);
        return result;
    }
    if let Some(result) = host(target, name, args) {
        return result;
    }
    let count = args.len();
    error::raise(
        Kind::IllegalArgument,
        &format!(
            "no method {name} taking {count} argument{} for {}",
            if count == 1 { "" } else { "s" },
            error::described(target)
        ),
    )
}

/// The methods the runtime's own values have, as their Java classes do;
/// None when `target` has no method `name` taking `args`.
unsafe fn host(target: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
    if let Some(object) = crate::host::host_of(target) {
        if let Some(result) = object.method(target, name, args) {
            return Some(result);
        }
    }
    if crate::value::tag_of(target) == ValueTag::Decimal {
        if let Some(result) = crate::decimal::method(target, name, args) {
            return Some(result);
        }
    }
    if let Some(writer) = crate::writer::writer_of(target) {
        match (name, args) {
            // Writer.write takes a string, or a character as its code.
            ("write" | "append" | "flush", _) if writer.is_closed() => {
                return Some(error::raise(Kind::Io, "Stream closed"));
            }
            ("write", [x]) => {
                writer.write(&text_of(*x)?);
                return Some(Value::nil());
            }
            // Writer.append writes and returns the writer.
            ("append", [x]) => {
                writer.write(&text_of(*x)?);
                clorus_retain(target);
                return Some(target);
            }
            ("flush", []) => {
                writer.flush();
                return Some(Value::nil());
            }
            ("close", []) => {
                writer.close();
                return Some(Value::nil());
            }
            _ => {}
        }
    }
    if let Some(pattern) = crate::regex::pattern_of(target) {
        match (name, args) {
            ("matcher", [s]) => return Some(crate::regex::clorus_re_matcher(target, *s)),
            ("pattern", []) => return Some(Value::string(&pattern.source)),
            _ => {}
        }
    }
    if let Some(reader) = crate::input::reader_of(target) {
        match (name, args) {
            // BufferedReader.readLine: the next line, nil at the end.
            ("readLine", []) => {
                return Some(reader.read_line().map_or_else(Value::nil, |line| Value::string(&line)));
            }
            // Reader.read: the next character's code, -1 at the end.
            ("read", []) => return Some(Value::long(reader.read_char().map_or(-1, |c| c as i64))),
            ("close", []) => {
                reader.close();
                return Some(Value::nil());
            }
            _ => {}
        }
    }
    if crate::value::tag_of(target) == ValueTag::Symbol {
        if let Some(result) = crate::classes::method(target, name, args) {
            return Some(result);
        }
    }
    if crate::value::tag_of(target) == ValueTag::String {
        let text = (*target).as_string().to_string();
        if let Some(result) = crate::string_methods::call(&text, name, args) {
            return Some(result);
        }
    }
    if error::is_exception_payload(target) {
        // Throwable's getters, and ExceptionInfo's getData.
        match (name, args) {
            ("getMessage" | "getLocalizedMessage", []) => return Some(error::field(target, "message")),
            ("getCause", []) => return Some(error::field(target, "cause")),
            ("getData", []) if error::payload_class(target).is_some_and(|c| c.name == "ExceptionInfo") => {
                return Some(error::field(target, "data"));
            }
            _ => {}
        }
    }
    match (name, args) {
        ("toString", []) => Some(Value::string(&crate::string::value_to_rust_string(target))),
        ("equals", [other]) => Some(Value::boolean(crate::value::clorus_equals(target, *other))),
        _ => None,
    }
}

/// What `Writer.write` writes for `x`: a string as it is, a character,
/// or a long as the character with that code; None for anything else.
unsafe fn text_of(x: *mut Value) -> Option<String> {
    match crate::value::tag_of(x) {
        ValueTag::String => Some((*x).as_string().to_string()),
        ValueTag::Char => Some((*x).as_char().to_string()),
        ValueTag::Long => char::from_u32(crate::value::long_of(x) as u32).map(String::from),
        _ => None,
    }
}
