/// String operations for Clorus
///
/// This module provides comprehensive string manipulation functions including
/// concatenation, extraction, splitting, joining, case conversion, and more.
///
/// All functions follow the Clorus memory model:
/// - Input strings are read-only
/// - New strings are created with refcount 1
/// - Caller owns the returned reference

use crate::value::{Value, ValueTag};
use crate::vector::PersistentVector;
use std::ffi::CStr;
use std::os::raw::c_char;

/// A REPL/display safety boundary for possibly unbounded sequences.  This is
/// deliberately internal for now; a user-configurable `*print-length*` needs
/// dynamic-var support rather than another global setting.
const GENERAL_SEQUENCE_PRINT_LIMIT: usize = 64;

/// Return a reader-compatible spelling for a character value.
pub fn char_to_reader_literal(ch: char) -> String {
    match ch {
        '\n' => "\\newline".to_string(),
        '\r' => "\\return".to_string(),
        '\t' => "\\tab".to_string(),
        ' ' => "\\space".to_string(),
        '\u{0008}' => "\\backspace".to_string(),
        '\u{000C}' => "\\formfeed".to_string(),
        c if c.is_control() => format!("\\u{:04x}", c as u32),
        c => format!("\\{}", c),
    }
}

/// Render a sequence without walking beyond the display boundary.
///
/// Each printed element may force one lazy cell.  The tail after the final
/// displayed element is never forced merely to decide whether to show `...`.
unsafe fn bounded_sequence_to_string(
    value: *mut Value,
    render_element: &dyn Fn(*mut Value) -> String,
) -> String {
    let mut current = crate::collections::clorus_seq(value);
    if crate::value::clorus_is_exception(current) {
        let rendered = render_element(current);
        crate::value::clorus_release(current);
        return rendered;
    }

    let mut parts = Vec::new();
    let mut truncated = false;

    loop {
        if current.is_null() || (*current).tag() == ValueTag::Nil {
            if !current.is_null() {
                crate::value::clorus_release(current);
            }
            break;
        }

        let first = crate::collections::clorus_first(current);
        parts.push(render_element(first));
        if !first.is_null() {
            crate::value::clorus_release(first);
        }

        let next = crate::collections::clorus_rest(current);
        crate::value::clorus_release(current);

        if parts.len() == GENERAL_SEQUENCE_PRINT_LIMIT {
            // Empty lists and nil are already known to be exhausted. Every
            // other tail might yield another item, but must stay unforced.
            truncated = !next.is_null()
                && (*next).tag() != ValueTag::Nil
                && !((*next).tag() == ValueTag::List
                    && crate::collections::clorus_count(next) == 0);
            if !next.is_null() {
                crate::value::clorus_release(next);
            }
            break;
        }

        current = crate::collections::clorus_seq(next);
        if !next.is_null() {
            crate::value::clorus_release(next);
        }
        if crate::value::clorus_is_exception(current) {
            parts.push(render_element(current));
            crate::value::clorus_release(current);
            break;
        }
    }

    if truncated {
        parts.push("...".to_string());
    }
    format!("({})", parts.join(" "))
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Convert a Value* to a Rust String for manipulation
///
/// Handles various value types:
/// - String: Direct extraction
/// - Number: Convert to string representation
/// - Keyword: Format as :keyword
/// - Boolean: "true" or "false"
/// - Nil: Empty string
/// - Collections: Print representation
pub(crate) unsafe fn value_to_rust_string(val: *mut Value) -> String {
    // `str`: nil is "", strings and characters are written raw; anything
    // else is written readably, nested strings quoted (Clojure's toString).
    if val.is_null() {
        return String::new();
    }
    match (*val).header().tag() {
        ValueTag::Nil => String::new(),
        ValueTag::String => (*val).as_string().to_string(),
        ValueTag::Char => (*val).as_char().to_string(),
        // Java's toString: a UUID's text, a Date in the local time zone.
        ValueTag::Uuid => crate::instant::literal(val).expect("a UUID").1,
        ValueTag::Inst => crate::instant::instant_string((*val).as_inst()),
        // A bare double is written as Java's toString ("Infinity", "NaN").
        ValueTag::Double => format_double((*val).as_double()),
        // A namespace's toString is its name.
        ValueTag::Namespace => crate::namespace::namespace_of(val).map_or_else(String::new, |ns| ns.name.clone()),
        // A string writer's text, as Java's StringWriter's toString.
        ValueTag::Writer => match crate::writer::writer_of(val).and_then(|w| w.text()) {
            Some(text) => text,
            None => print_value(val, PrintMode::Readable),
        },
        // A pattern's toString is its source.
        ValueTag::Regex => (*((*val).as_ptr() as *const crate::regex::Pattern)).source.clone(),
        _ => print_value(val, PrintMode::Readable),
    }
}

/// Create a String Value* from a Rust String
/// FIXED: Box the string to keep it alive before creating Value
unsafe fn rust_string_to_value(s: String) -> *mut Value {
    // The key is that Value::string expects a &str that will be copied.
    // We create a Box to give the String a stable heap location,
    // then leak it so Value::string's internal Box::new(s.to_string())
    // gets a stable reference. The Value's refcount will manage cleanup.
    let stable_ref: &'static str = Box::leak(Box::new(s));
    Value::string(stable_ref)
}

/// Get string from Value*, returns None if not a string
unsafe fn get_string_value(val: *mut Value) -> Option<String> {
    if val.is_null() {
        return None;
    }

    if (*val).header().tag() == ValueTag::String {
        Some(value_to_rust_string(val))
    } else {
        None
    }
}

// ============================================================================
// Core String Operations
// ============================================================================

/// String concatenation - convert all arguments to strings and concatenate
///
/// (str "hello" " " "world") => "hello world"
/// (str "count: " 42) => "count: 42"
/// (str nil) => ""
///
/// Takes a vector of values as argument
#[no_mangle]
pub extern "C" fn clorus_str(args: *mut Value) -> *mut Value {
    if args.is_null() {
        return unsafe { rust_string_to_value(String::new()) };
    }

    unsafe {
        // Args should be a vector
        if (*args).header().tag() != ValueTag::Vector {
            return rust_string_to_value(String::new());
        }

        let vec_ptr = (*args).as_ptr() as *mut PersistentVector;
        let count = (*vec_ptr).count();

        let mut result = String::new();

        for i in 0..count {
            let elem = PersistentVector::nth(vec_ptr, i);
            result.push_str(&value_to_rust_string(elem));
            crate::value::clorus_release(elem);
        }

        rust_string_to_value(result)
    }
}

/// Substring extraction from start to end of string
///
/// (subs "hello world" 6) => "world"
/// (subs "hello" 1) => "ello"
#[no_mangle]
pub extern "C" fn clorus_subs2(s: *mut Value, start: i64) -> *mut Value {
    unsafe {
        let string = match get_string_value(s) {
            Some(s) => s,
            None => return rust_string_to_value(String::new()),
        };

        let chars: Vec<char> = string.chars().collect();
        let start_idx = (start.max(0) as usize).min(chars.len());

        if start_idx == chars.len() {
            return rust_string_to_value(String::new());
        }

        let result: String = chars[start_idx..].iter().collect();
        rust_string_to_value(result)
    }
}

/// Substring extraction from start to end (exclusive)
///
/// (subs "hello world" 0 5) => "hello"
/// (subs "hello" 1 4) => "ell"
#[no_mangle]
pub extern "C" fn clorus_subs3(s: *mut Value, start: i64, end: i64) -> *mut Value {
    unsafe {
        let string = match get_string_value(s) {
            Some(s) => s,
            None => return rust_string_to_value(String::new()),
        };

        let chars: Vec<char> = string.chars().collect();
        let start_idx = start.max(0) as usize;
        let end_idx = end.max(0) as usize;

        // Clamp Unicode-scalar indexes to the string bounds.
        let start_idx = start_idx.min(chars.len());
        let end_idx = end_idx.min(chars.len());

        if start_idx >= end_idx {
            return rust_string_to_value(String::new());
        }

        let result: String = chars[start_idx..end_idx].iter().collect();
        rust_string_to_value(result)
    }
}

/// Join collection elements with separator
///
/// (join "," ["a" "b" "c"]) => "a,b,c"
/// (join " " [1 2 3]) => "1 2 3"
#[no_mangle]
pub extern "C" fn clorus_join(sep: *mut Value, coll: *mut Value) -> *mut Value {
    unsafe {
        let separator = match get_string_value(sep) {
            Some(s) => s,
            None => String::new(),
        };

        if coll.is_null() {
            return rust_string_to_value(String::new());
        }

        // Join is a sequence consumer. Walking `seq`/`first`/`rest` keeps
        // vectors, lists, maps, sets, and native lazy sequences on the same
        // contract; count/nth-only loops silently treated a LazySeq as empty.
        let mut current = crate::collections::clorus_seq(coll);
        if crate::value::clorus_is_exception(current) {
            return current;
        }

        let mut parts = Vec::new();
        loop {
            if current.is_null() || (*current).tag() == ValueTag::Nil {
                if !current.is_null() {
                    crate::value::clorus_release(current);
                }
                break;
            }

            let elem = crate::collections::clorus_first(current);
            if crate::value::clorus_is_exception(elem) {
                crate::value::clorus_release(current);
                return elem;
            }
            parts.push(value_to_rust_string(elem));
            crate::value::clorus_release(elem);

            let rest = crate::collections::clorus_rest(current);
            crate::value::clorus_release(current);
            current = crate::collections::clorus_seq(rest);
            if !rest.is_null() {
                crate::value::clorus_release(rest);
            }
            if crate::value::clorus_is_exception(current) {
                return current;
            }
        }

        rust_string_to_value(parts.join(&separator))
    }
}

// ============================================================================
// String Predicates
// ============================================================================

/// Check if value is a string
///
/// (string? "hello") => true
/// (string? 42) => false
#[no_mangle]
pub extern "C" fn clorus_is_string(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }

    unsafe {
        (*val).header().tag() == ValueTag::String
    }
}

#[no_mangle]
pub extern "C" fn clorus_is_string_i32(val: *mut Value) -> i32 {
    if clorus_is_string(val) { 1 } else { 0 }
}

// ============================================================================
// String Comparison
// ============================================================================


/// Create a string value from a C string pointer
/// Used for map destructuring with :strs
#[no_mangle]
pub extern "C" fn clorus_string(s_ptr: *const c_char) -> *mut Value {
    if s_ptr.is_null() {
        return Value::nil();
    }

    unsafe {
        let c_str = CStr::from_ptr(s_ptr);
        let s = c_str.to_str().unwrap_or("");
        rust_string_to_value(s.to_string())
    }
}

/// pr-str - Print to string with readable representation
///
/// Converts a value to a readable string representation:
/// - Strings are quoted and escaped
/// - Keywords include the colon
/// - Other values use their display format
///
/// # Arguments
/// * `val` - The value to convert to string
///
/// # Returns
/// A new String Value with the readable representation
#[no_mangle]
pub extern "C" fn clorus_string_data(val: *mut Value) -> *const c_char {
    unsafe {
        if val.is_null() {
            return std::ptr::null();
        }

        // Extract string from Value*
        if (*val).header().tag() != ValueTag::String {
            return std::ptr::null();
        }

        let rust_str = (*val).as_string();

        // Convert to C string and leak (caller must manage)
        // This is safe for protocol dispatch where we only read during dispatch
        let c_string = std::ffi::CString::new(rust_str).unwrap();
        c_string.into_raw() as *const c_char
    }
}

/// pr-str - Print to string with readable representation
///
/// Converts a value to a readable string representation:
/// - Strings are quoted and escaped
/// - Keywords include the colon
/// - Other values use their display format
///
/// # Arguments
/// * `val` - The value to convert to string
///
/// # Returns
/// A new String Value with the readable representation
#[no_mangle]
pub extern "C" fn clorus_pr_str(val: *mut Value) -> *mut Value {
    unsafe {
        let result = value_to_pr_string(val);
        rust_string_to_value(result)
    }
}

/// How a value is written, as Clojure's `*print-readably*`: `Readable` is
/// `pr` (strings quoted, characters as reader literals), `Display` is
/// `print` (both written raw). Nested values use the same mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrintMode {
    Readable,
    Display,
}

/// Readable representation, as `pr-str`.
pub(crate) unsafe fn value_to_pr_string(val: *mut Value) -> String {
    print_value(val, PrintMode::Readable)
}

/// Display representation, as `print-str`.
pub(crate) unsafe fn value_to_print_string(val: *mut Value) -> String {
    print_value(val, PrintMode::Display)
}

fn quote_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// An exception (its payload map), as `#error {:kind :message :data
/// :cause}`: `:kind` for an error the runtime raised (not for `ex-info`),
/// `:data` and `:cause` when it has them.
unsafe fn print_exception(payload: *mut Value, nested: &dyn Fn(*mut Value) -> String) -> String {
    let field = |key: &str| {
        let key = Value::keyword(key);
        let value = crate::map::clorus_map_get(payload, key);
        crate::value::clorus_release(key);
        value
    };
    let mut parts = Vec::new();
    for key in ["kind", "message", "data", "cause"] {
        let value = field(key);
        if !value.is_null() && (*value).tag() != ValueTag::Nil {
            parts.push(format!(":{key} {}", nested(value)));
        }
        crate::value::clorus_release(value);
    }
    format!("#error {{{}}}", parts.join(", "))
}

/// Write `val` as Clojure prints it. Every value kind is matched here, so a
/// new kind must decide how it prints.
pub(crate) unsafe fn print_value(val: *mut Value, mode: PrintMode) -> String {
    if val.is_null() {
        return "nil".to_string();
    }
    let nested = |v: *mut Value| print_value(v, mode);
    match (*val).header().tag() {
        ValueTag::Nil => "nil".to_string(),
        ValueTag::Bool => if (*val).as_bool() { "true" } else { "false" }.to_string(),
        ValueTag::Long => (*val).as_long().to_string(),
        ValueTag::Double => {
            // Printed forms use the reader's symbolic values.
            let d = (*val).as_double();
            if d.is_nan() {
                "##NaN".to_string()
            } else if d.is_infinite() {
                if d > 0.0 { "##Inf" } else { "##-Inf" }.to_string()
            } else {
                format_double(d)
            }
        }
        ValueTag::String => match mode {
            PrintMode::Readable => quote_string((*val).as_string()),
            PrintMode::Display => (*val).as_string().to_string(),
        },
        ValueTag::Char => match mode {
            PrintMode::Readable => char_to_reader_literal((*val).as_char()),
            PrintMode::Display => (*val).as_char().to_string(),
        },
        ValueTag::Keyword => format!(":{}", (*val).as_keyword()),
        ValueTag::Symbol => (*val).as_symbol().to_string(),
        ValueTag::Vector => {
            let vec_ptr = (*val).as_ptr() as *mut PersistentVector;
            let mut parts = Vec::new();
            for i in 0..(*vec_ptr).count() {
                let elem = PersistentVector::nth(vec_ptr, i);
                parts.push(nested(elem));
                crate::value::clorus_release(elem);
            }
            format!("[{}]", parts.join(" "))
        }
        ValueTag::List => {
            let mut parts = Vec::new();
            let mut current = val;
            while crate::list::clorus_list_count(current) > 0 {
                let first = crate::list::clorus_list_first(current);
                parts.push(nested(first));
                crate::value::clorus_release(first);
                let next = crate::list::clorus_list_rest(current);
                if current != val {
                    crate::value::clorus_release(current);
                }
                current = next;
            }
            if current != val {
                crate::value::clorus_release(current);
            }
            format!("({})", parts.join(" "))
        }
        ValueTag::LazySeq | ValueTag::SeqNode | ValueTag::VectorSeq => {
            bounded_sequence_to_string(val, &nested)
        }
        // An exception, as `catch` binds it, prints as Clojure prints one,
        // #error {...}: what it says, not how Clorus keeps it.
        ValueTag::HashMap if crate::error::is_exception_payload(val) => print_exception(val, &nested),
        ValueTag::HashMap => {
            // In the map's own order, which is `seq`'s, as Clojure prints.
            let map_ptr = (*val).as_ptr() as *mut crate::map::ClorusHashMap;
            let rendered: Vec<String> = (*map_ptr)
                .entries_iter()
                .into_iter()
                .map(|(k, v)| format!("{} {}", nested(k), nested(v)))
                .collect();
            match (*map_ptr).type_info() {
                None => format!("{{{}}}", rendered.join(", ")),
                Some(t) if t.kind == crate::map::TypeKind::Record => {
                    format!("#{}{{{}}}", t.name, rendered.join(", "))
                }
                Some(t) => format!("#object[{}]", t.name),
            }
        }
        ValueTag::HashSet => {
            let set_ptr = (*val).as_ptr() as *mut crate::set::ClorusHashSet;
            // In the set's own order, which is `seq`'s, as Clojure prints.
            let elems: Vec<String> = (*set_ptr).values().iter().map(|e| nested(*e)).collect();
            format!("#{{{}}}", elems.join(" "))
        }
        ValueTag::Exception => {
            let payload = (*val).as_exception_payload();
            if crate::error::is_exception_payload(payload) {
                nested(payload)
            } else {
                format!("#error {{:thrown {}}}", nested(payload))
            }
        }
        ValueTag::Function | ValueTag::MultiArityFunction => "#<function>".to_string(),
        ValueTag::Atom => "#<atom>".to_string(),
        ValueTag::Ref => "#<ref>".to_string(),
        ValueTag::Agent => "#<agent>".to_string(),
        ValueTag::Channel => "#<channel>".to_string(),
        ValueTag::Var => {
            let var_ptr = (*val).as_var();
            if var_ptr.is_null() {
                "#<var>".to_string()
            } else {
                if (&(*var_ptr).name).is_empty() {
                    // A var with no name, as with-local-vars makes.
                    "#<Var: --unnamed-->".to_string()
                } else {
                    format!("#'{}", (*var_ptr).name)
                }
            }
        }
        ValueTag::OpaquePointer => "#<opaque-pointer>".to_string(),
        // As Java prints an object: its class and identity.
        ValueTag::Transient | ValueTag::Array => {
            let class = crate::protocols::class_name(val);
            let id = crate::hash::hasheq(val) as u32;
            format!("#object[{class} 0x{id:x} {}]", quote_string(&format!("{class}@{id:x}")))
        }
        // As Clojure prints a namespace: its class, identity and name.
        ValueTag::Writer => format!(
            "#object[{} 0x{:x} {}]",
            crate::protocols::class_name(val),
            crate::hash::hasheq(val) as u32,
            quote_string(&crate::writer::writer_of(val).and_then(|w| w.text()).unwrap_or_default())
        ),
        ValueTag::Namespace => {
            let name = crate::namespace::namespace_of(val).map_or("", |ns| ns.name.as_str());
            format!("#object[clojure.lang.Namespace 0x{:x} \"{name}\"]", crate::hash::hasheq(val) as u32)
        }
        ValueTag::Deferred => {
            let d = &*((*val).as_ptr() as *const crate::deferred::Deferred);
            let state = if d.is_realized() { ":ready" } else { ":pending" };
            format!("#object[{} {{:status {state}}}]", d.class_name())
        }
        ValueTag::Regex => {
            let pattern = (*val).as_ptr() as *const crate::regex::Pattern;
            format!("#\"{}\"", (*pattern).source)
        }
        ValueTag::Uuid | ValueTag::Inst => {
            let (tag, text) = crate::instant::literal(val).expect("a UUID or an instant");
            format!("#{tag} \"{text}\"")
        }
        ValueTag::Socket => {
            let handle = (*val).as_ptr() as *const crate::net::SocketHandle;
            match &*handle {
                crate::net::SocketHandle::Listener(Some(_)) => "#<tcp-listener>".to_string(),
                crate::net::SocketHandle::Listener(None) => "#<tcp-listener: closed>".to_string(),
                crate::net::SocketHandle::Stream(Some(_)) => "#<tcp-stream>".to_string(),
                crate::net::SocketHandle::Stream(None) => "#<tcp-stream: closed>".to_string(),
            }
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_str_concatenation() {
        unsafe {
            let mut vec = PersistentVector::empty();
            let s1 = rust_string_to_value("hello".to_string());
            let s2 = rust_string_to_value(" ".to_string());
            let s3 = rust_string_to_value("world".to_string());

            vec = PersistentVector::conj(vec, s1);
            vec = PersistentVector::conj(vec, s2);
            vec = PersistentVector::conj(vec, s3);

            let vec_val = Value::from_ptr(ValueTag::Vector, vec as *mut u8);
            let result = clorus_str(vec_val);

            let result_str = value_to_rust_string(result);
            assert_eq!(result_str, "hello world");

            crate::value::clorus_release(result);
            crate::value::clorus_release(vec_val);
        }
    }

    #[test]
    fn test_subs() {
        unsafe {
            let s = rust_string_to_value("hello world".to_string());

            let result = clorus_subs3(s, 0, 5);
            let result_str = value_to_rust_string(result);
            assert_eq!(result_str, "hello");

            crate::value::clorus_release(result);

            let result2 = clorus_subs2(s, 6);
            let result2_str = value_to_rust_string(result2);
            assert_eq!(result2_str, "world");

            crate::value::clorus_release(result2);
            crate::value::clorus_release(s);
        }
    }

}

/// A double as Clojure prints it: always with a decimal point (`50.0`),
/// scientific notation outside [1e-3, 1e7) (`1.0E21`, `1.5E-7`), and
/// `NaN`, `Infinity`, `-Infinity`. Digits are the shortest that round-trip.
pub fn format_double(num: f64) -> String {
    if num.is_nan() {
        return "NaN".to_string();
    }
    if num.is_infinite() {
        return if num > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let magnitude = num.abs();
    if magnitude == 0.0 || (1e-3..1e7).contains(&magnitude) {
        let plain = format!("{num}");
        return if plain.contains('.') { plain } else { format!("{plain}.0") };
    }
    let mut scientific = format!("{num:e}");
    if !scientific.split_once('e').expect("{:e} always has an exponent").0.contains('.') {
        // Java writes at least two significant digits, choosing the two
        // closest to the exact value: Double.MIN_VALUE is 4.9E-324, where
        // the shortest one-digit form is 5e-324.
        let two_digits = format!("{num:.1e}");
        scientific = if two_digits.parse::<f64>() == Ok(num) { two_digits } else { scientific };
    }
    let (mantissa, exponent) = scientific.split_once('e').expect("{:e} always has an exponent");
    if mantissa.contains('.') {
        format!("{mantissa}E{exponent}")
    } else {
        format!("{mantissa}.0E{exponent}")
    }
}

#[cfg(test)]
mod format_double_tests {
    use super::format_double;

    #[test]
    fn matches_clojure_printing() {
        for (value, expected) in [
            (50.0, "50.0"),
            (2.5, "2.5"),
            (-0.0, "-0.0"),
            (0.0, "0.0"),
            (1.0 / 3.0, "0.3333333333333333"),
            (1e21, "1.0E21"),
            (1.5e-7, "1.5E-7"),
            (1e7, "1.0E7"),
            (9999999.0, "9999999.0"),
            (0.001, "0.001"),
            (-2.5e10, "-2.5E10"),
            (f64::from_bits(1), "4.9E-324"),
            (f64::MAX, "1.7976931348623157E308"),
            (1e100, "1.0E100"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_eq!(format_double(value), expected, "{value:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

use crate::interfaces::{ContainsKey, Counted, ILookup, Indexed, Raises, Seqable, ValueType};

/// A string: a seq of its characters, counted and indexed by them, as
/// Clojure's `RT` treats a `String`.
pub(crate) struct StringType;
pub(crate) static STRING: StringType = StringType;

/// The character at `index`, if there is one.
unsafe fn char_at(this: *mut Value, index: i64) -> Option<*mut Value> {
    usize::try_from(index).ok().and_then(|i| (*this).as_string().chars().nth(i)).map(Value::char)
}

/// A number key as a string index: its integer part, as Java's
/// `Number.intValue` gives it; None for a key that is not a number.
unsafe fn number_index(key: *mut Value) -> Option<i64> {
    match if key.is_null() { ValueTag::Nil } else { (*key).tag() } {
        ValueTag::Long => Some((*key).as_long()),
        ValueTag::Double => Some((*key).as_double() as i64),
        _ => None,
    }
}

impl ValueType for StringType {
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
    fn contains(&self) -> Option<&dyn ContainsKey> {
        Some(self)
    }
}

impl Seqable for StringType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let chars: Vec<*mut Value> = (*this).as_string().chars().map(Value::char).collect();
        let seq = crate::interfaces::list_seq(&chars);
        chars.into_iter().for_each(|c| crate::value::clorus_release(c));
        Ok(seq)
    }
}

impl Counted for StringType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok((*this).as_string().chars().count() as i64)
    }
}

impl Indexed for StringType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        Ok(char_at(this, index))
    }
}

impl ILookup for StringType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(number_index(key).and_then(|i| char_at(this, i)))
    }
}

impl ContainsKey for StringType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        Ok(number_index(key).is_some_and(|i| i >= 0 && i < (*this).as_string().chars().count() as i64))
    }
}
