//! `(.method target args*)`, Clojure's method call: the method of that name
//! the target's type implements (a `deftype`'s, record's or `reify`'s
//! method of a protocol or interface), else one of the methods the
//! runtime's own values have as their Java classes do (a writer's `write`,
//! `toString` of anything, an exception's `getMessage`). Clorus has no Java
//! classes: these are the methods Clojure code calls on the values it
//! prints to, closes and catches.

use crate::error::{self, Kind};
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// `(.name target args…)`: `name` a string, `args` a vector of the other
/// arguments. Borrows its arguments; the result is owned.
///
/// # Safety
///
/// `target`, `name` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_method_call(target: *mut Value, name: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let name = (*name).as_string().to_string();
        let args: Vec<*mut Value> =
            (0..crate::collections::clorus_count(args)).map(|i| crate::collections::clorus_nth(args, i)).collect();
        let result = call(target, &name, &args);
        crate::value::release_all(args);
        result
    }
}

/// What follows a method's name in the name of a chain of method calls a
/// Rust value registers (`as_str#c…`): one the links of
/// `(.as-str (.find re text))` are called as, in one call.
pub const CHAIN_MARK: &str = "#c";

/// Whether a bridge registered a chain of method calls (see
/// [`CHAIN_MARK`]): until one does, compiled code calls a chain's links in
/// turn without asking the runtime for one.
pub(crate) static CHAINS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`CHAINS`], for compiled code: 1 when a bridge registered a chain.
#[no_mangle]
pub extern "C" fn clorus_method_chains() -> u8 {
    CHAINS.load(std::sync::atomic::Ordering::Relaxed) as u8
}

/// A chain of method calls, `(.c (.b (.a target a-args…) b-args…) c-args…)`,
/// where a bridge registered one (see [`clorus_method_chains`]): `names`
/// the links' names, innermost first, `lists` (`count` of them) their
/// argument vectors; `chains` the names of the methods a Rust value
/// registers for the first two links, the first three, and so on, each
/// calling those links as one, where a link's value borrows what it was
/// called on or given (regex's `find`, whose `Match` borrows the text).
/// The longest `target` has is called, then the links after it one by
/// one, as their forms are. All borrowed, the result owned.
///
/// # Safety
///
/// `target`, `names`, `chains` and the `count` values at `lists` are live
/// values, borrowed: `names` and `chains` vectors of strings, each of
/// `lists` a vector, as the compiler makes them; see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_method_chain(
    target: *mut Value,
    names: *mut Value,
    chains: *mut Value,
    lists: *const *mut Value,
    count: usize,
) -> *mut Value {
    unsafe {
        let items = |list: *mut Value| -> Vec<*mut Value> {
            (0..crate::collections::clorus_count(list)).map(|i| crate::collections::clorus_nth(list, i)).collect()
        };
        let (names, chains) = (items(names), items(chains));
        let args: Vec<Vec<*mut Value>> = std::slice::from_raw_parts(lists, count).iter().map(|list| items(*list)).collect();
        // The longest chain of the first links the value has.
        let mut fused = None;
        if let Some(object) = crate::host::host_of(target).filter(|_| !target.is_null()) {
            for (j, chain) in chains.iter().enumerate().rev() {
                let all: Vec<*mut Value> = args[..j + 2].iter().flatten().copied().collect();
                if let Some(value) = object.method(target, (**chain).as_string(), &all) {
                    fused = Some((value, j + 2));
                    break;
                }
            }
        }
        let (mut value, done) = match fused {
            Some(fused) => fused,
            None => (call(target, (*names[0]).as_string(), &args[0]), 1),
        };
        for (name, args) in names.iter().zip(&args).skip(done) {
            if crate::error::is_exception(value) {
                break;
            }
            let next = call(value, (**name).as_string(), args);
            clorus_release(value);
            value = next;
        }
        for list in args {
            crate::value::release_all(list);
        }
        crate::value::release_all(names);
        crate::value::release_all(chains);
        value
    }
}

/// What follows a method's name in a Rust method call of its own (`new#…`,
/// whose closures' values the bridge gives Rust types): the call's own
/// adapter on a Rust value, the method `new` on any other.
const OWN_CALL: char = '#';

/// `(.name target args…)`, the arguments borrowed; the result owned.
pub(crate) unsafe fn call(target: *mut Value, own: &str, args: &[*mut Value]) -> *mut Value {
    let name = own.split(OWN_CALL).next().unwrap_or(own);
    if target.is_null() || unsafe { crate::value::tag_of(target) } == ValueTag::Nil {
        return error::raise(Kind::Nil, &format!("can't call .{name} on nil"));
    }
    // A Rust value's, by the call's own name first.
    if own != name {
        if let Some(result) = unsafe { crate::host::host_of(target) }.and_then(|object| unsafe { object.method(target, own, args) }) {
            return result;
        }
    }
    if let Some(method) = unsafe { crate::protocols::method_named(target, name) } {
        let all: Vec<*mut Value> = std::iter::once(target).chain(args.iter().copied()).collect();
        let result = unsafe { crate::function::clorus_function_call(method, all.as_ptr(), all.len() as i32) };
        unsafe { clorus_release(method) };
        return result;
    }
    if let Some(result) = unsafe { host(target, name, args) } {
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
    if let Some(object) = unsafe { crate::host::host_of(target) } {
        if let Some(result) = unsafe { object.method(target, name, args) } {
            return Some(result);
        }
    }
    if unsafe { crate::value::tag_of(target) } == ValueTag::Decimal {
        if let Some(result) = unsafe { crate::decimal::method(target, name, args) } {
            return Some(result);
        }
    }
    if let Some(writer) = unsafe { crate::writer::writer_of(target) } {
        match (name, args) {
            // Writer.write takes a string, or a character as its code.
            ("write" | "append" | "flush", _) if writer.is_closed() => {
                return Some(error::raise(Kind::Io, "Stream closed"));
            }
            ("write", [x]) => {
                writer.write(&unsafe { text_of(*x) }?);
                return Some(Value::nil());
            }
            // Writer.append writes and returns the writer.
            ("append", [x]) => {
                writer.write(&unsafe { text_of(*x) }?);
                unsafe { clorus_retain(target) };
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
    if let Some(pattern) = unsafe { crate::regex::pattern_of(target) } {
        match (name, args) {
            ("matcher", [s]) => return Some(unsafe { crate::regex::clorus_re_matcher(target, *s) }),
            ("pattern", []) => return Some(Value::string(&pattern.source)),
            _ => {}
        }
    }
    if let Some(reader) = unsafe { crate::input::reader_of(target) } {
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
    if unsafe { crate::value::tag_of(target) } == ValueTag::Symbol {
        if let Some(result) = unsafe { crate::classes::method(target, name, args) } {
            return Some(result);
        }
    }
    if unsafe { crate::value::tag_of(target) } == ValueTag::String {
        let text = unsafe { (*target).as_string() }.to_string();
        if let Some(result) = unsafe { crate::string_methods::call(&text, name, args) } {
            return Some(result);
        }
    }
    if error::is_exception_payload(target) {
        // Throwable's getters, and ExceptionInfo's getData.
        match (name, args) {
            ("getMessage" | "getLocalizedMessage", []) => return Some(unsafe { error::field(target, "message") }),
            ("getCause", []) => return Some(unsafe { error::field(target, "cause") }),
            ("getData", []) if error::payload_class(target).is_some_and(|c| c.name == "ExceptionInfo") => {
                return Some(unsafe { error::field(target, "data") });
            }
            _ => {}
        }
    }
    match (name, args) {
        ("toString", []) => Some(Value::string(&unsafe { crate::string::value_to_rust_string(target) })),
        ("equals", [other]) => Some(Value::boolean(unsafe { crate::value::clorus_equals(target, *other) })),
        _ => None,
    }
}

/// What `Writer.write` writes for `x`: a string as it is, a character,
/// or a long as the character with that code; None for anything else.
unsafe fn text_of(x: *mut Value) -> Option<String> {
    match unsafe { crate::value::tag_of(x) } {
        ValueTag::String => Some(unsafe { (*x).as_string() }.to_string()),
        ValueTag::Char => Some(unsafe { (*x).as_char() }.to_string()),
        ValueTag::Long => char::from_u32(unsafe { crate::value::long_of(x) } as u32).map(String::from),
        _ => None,
    }
}
