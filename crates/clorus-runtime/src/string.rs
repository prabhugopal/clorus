//! String operations for Clorus
//!
//! This module provides comprehensive string manipulation functions including
//! concatenation, extraction, splitting, joining, case conversion, and more.
//!
//! All functions follow the Clorus memory model:
//! - Input strings are read-only
//! - New strings are created with refcount 1
//! - Caller owns the returned reference

use crate::value::{Value, ValueTag};
use crate::vector::PersistentVector;
use std::os::raw::c_char;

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
    (unsafe { str_of(val) }).unwrap_or_else(|exception| {
        unsafe { crate::value::clorus_release(exception) };
        unsafe { crate::printer::print_plain(val, PrintMode::Readable) }
    })
}

/// `(str x)`: nil is "", strings and characters are written raw; a record,
/// type or reify instance, or a reference, is Java's `Object.toString`
/// (`user.P@1f`, `clojure.lang.Atom@2a`);
/// anything else is written readably, nested strings quoted (Clojure's
/// toString). An exception a `print-method` method threw is the error.
pub(crate) unsafe fn str_of(val: *mut Value) -> Result<String, *mut Value> {
    if val.is_null() {
        return Ok(String::new());
    }
    // An exception, as Java's Throwable.toString: its class, then its
    // message; an ExceptionInfo's data after that.
    if let Some(class) = crate::error::payload_class(val) {
        let field = |key: &str| {
            let key = Value::keyword(key);
            let value = unsafe { crate::map::clorus_map_get(val, key) };
            unsafe { crate::value::clorus_release(key) };
            value
        };
        let (message, data) = (field("message"), field("data"));
        let said = (!message.is_null() && unsafe { crate::value::tag_of(message) } != ValueTag::Nil).then(|| unsafe { str_of(message) }).transpose();
        let data_text = (class.name == "ExceptionInfo").then(|| unsafe { print_value(data, PrintMode::Readable) });
        unsafe { crate::value::clorus_release(message) };
        unsafe { crate::value::clorus_release(data) };
        let mut text = class.name.to_string();
        if let Some(said) = said? {
            text.push_str(": ");
            text.push_str(&said);
        }
        if let Some(data_text) = data_text {
            text.push(' ');
            text.push_str(&data_text);
        }
        return Ok(text);
    }
    // A type's own toString (Object's, as a deftype, reify or proxy
    // overrides it), as Java calls it.
    if unsafe { crate::protocols::type_info(val) }.is_some() {
        if let Some(method) = unsafe { crate::protocols::method_named(val, "toString") } {
            let result = unsafe { crate::function::clorus_function_call(method, [val].as_ptr(), 1) };
            unsafe { crate::value::clorus_release(method) };
            if unsafe { crate::value::clorus_is_exception(result) } {
                return Err(result);
            }
            let text = unsafe { str_of(result) };
            unsafe { crate::value::clorus_release(result) };
            return text;
        }
    }
    // As Java's Object.toString: a record, type or reify instance, and the
    // references (atoms, refs, agents, delays, promises, futures).
    if unsafe { crate::protocols::type_info(val) }.is_some()
        || unsafe { matches!(crate::value::tag_of(val), ValueTag::Atom | ValueTag::Ref | ValueTag::Agent | ValueTag::Deferred) }
    {
        return Ok(unsafe { crate::printer::identity_string(val) });
    }
    // A vector vector-of made is a type with no toString of its own: its
    // class and its List hashCode, as Java's Object.toString gives.
    if unsafe { crate::vector::is_typed(val) } {
        return Ok(unsafe { format!("{}@{:x}", crate::protocols::class_name(val), crate::hash::java_hash(val)? as u32) });
    }
    Ok(match unsafe { crate::value::header_of(val) }.tag() {
        // Their toString, which no print setting changes.
        ValueTag::Long => (unsafe { crate::value::long_of(val) }).to_string(),
        ValueTag::BigInt | ValueTag::Ratio => unsafe { crate::bignum::text(val) },
        ValueTag::Decimal => unsafe { crate::decimal::text(val) },
        ValueTag::Bool => if unsafe { (*val).as_bool() } { "true" } else { "false" }.to_string(),
        ValueTag::Keyword => unsafe { format!(":{}", (*val).as_keyword()) },
        ValueTag::Symbol => (unsafe { (*val).as_symbol() }).to_string(),
        ValueTag::Nil => String::new(),
        ValueTag::String => (unsafe { (*val).as_string() }).to_string(),
        ValueTag::Char => (unsafe { (*val).as_char() }).to_string(),
        // Java's toString: a UUID's text, a Date in the local time zone.
        ValueTag::Uuid => crate::instant::literal(val).expect("a UUID").1,
        ValueTag::Inst => crate::instant::instant_string(unsafe { (*val).as_inst() }),
        // A bare double is written as Java's toString ("Infinity", "NaN").
        ValueTag::Double => format_double(unsafe { (*val).as_double() }),
        // A namespace's toString is its name.
        ValueTag::Namespace => (unsafe { crate::namespace::namespace_of(val) }).map_or_else(String::new, |ns| ns.name.clone()),
        // A string writer's text, as Java's StringWriter's toString.
        ValueTag::Writer => match unsafe { crate::writer::writer_of(val) }.and_then(|w| w.text()) {
            Some(text) => text,
            None => (unsafe { crate::printer::print(val, PrintMode::Readable) })?,
        },
        // An object's toString.
        ValueTag::Host => {
            (unsafe { crate::host::host_of(val) }).and_then(|o| o.text()).unwrap_or_else(|| unsafe { crate::printer::identity_string(val) })
        }
        // A pattern's toString is its source.
        ValueTag::Regex => unsafe { (*((*val).as_ptr() as *const crate::regex::Pattern)).source.clone() },
        _ => (unsafe { crate::printer::print(val, PrintMode::Readable) })?,
    })
}

/// A string Value of `s` (Value::string copies it).
unsafe fn rust_string_to_value(s: String) -> *mut Value {
    Value::string(&s)
}

/// Get string from Value*, returns None if not a string
unsafe fn get_string_value(val: *mut Value) -> Option<String> {
    if val.is_null() {
        return None;
    }

    if unsafe { crate::value::header_of(val) }.tag() == ValueTag::String {
        Some(unsafe { value_to_rust_string(val) })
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
///
/// # Safety
///
/// `args` is a live value (`args` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_str(args: *mut Value) -> *mut Value {
    if args.is_null() {
        return unsafe { rust_string_to_value(String::new()) };
    }

    {
        // Args should be a vector
        if unsafe { crate::value::header_of(args) }.tag() != ValueTag::Vector {
            return unsafe { rust_string_to_value(String::new()) };
        }

        let vec_ptr = unsafe { (*args).as_ptr() } as *mut PersistentVector;
        let count = unsafe { (*vec_ptr).count() };

        // One string is its own text: the same string, as Clojure's
        // `(.toString s)` is.
        if count == 1 {
            let only = unsafe { PersistentVector::nth(vec_ptr, 0) };
            if !only.is_null() && unsafe { crate::value::header_of(only) }.tag() == ValueTag::String {
                return only;
            }
            unsafe { crate::value::clorus_release(only) };
        }

        let mut result = String::new();

        for i in 0..count {
            let elem = unsafe { PersistentVector::nth(vec_ptr, i) };
            let text = unsafe { str_of(elem) };
            unsafe { crate::value::clorus_release(elem) };
            match text {
                Ok(text) => result.push_str(&text),
                Err(exception) => return exception,
            }
        }

        unsafe { rust_string_to_value(result) }
    }
}

/// Substring extraction from start to end of string
///
/// (subs "hello world" 6) => "world"
/// (subs "hello" 1) => "ello"
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_subs2(s: *mut Value, start: i64) -> *mut Value {
    let string = match unsafe { get_string_value(s) } {
        Some(s) => s,
        None => return unsafe { rust_string_to_value(String::new()) },
    };

    let chars: Vec<char> = string.chars().collect();
    let start_idx = (start.max(0) as usize).min(chars.len());

    if start_idx == chars.len() {
        return unsafe { rust_string_to_value(String::new()) };
    }

    let result: String = chars[start_idx..].iter().collect();
    unsafe { rust_string_to_value(result) }
}

/// Substring extraction from start to end (exclusive)
///
/// (subs "hello world" 0 5) => "hello"
/// (subs "hello" 1 4) => "ell"
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_subs3(s: *mut Value, start: i64, end: i64) -> *mut Value {
    let string = match unsafe { get_string_value(s) } {
        Some(s) => s,
        None => return unsafe { rust_string_to_value(String::new()) },
    };

    let chars: Vec<char> = string.chars().collect();
    let start_idx = start.max(0) as usize;
    let end_idx = end.max(0) as usize;

    // Clamp Unicode-scalar indexes to the string bounds.
    let start_idx = start_idx.min(chars.len());
    let end_idx = end_idx.min(chars.len());

    if start_idx >= end_idx {
        return unsafe { rust_string_to_value(String::new()) };
    }

    let result: String = chars[start_idx..end_idx].iter().collect();
    unsafe { rust_string_to_value(result) }
}

/// Join collection elements with separator
///
/// (join "," ["a" "b" "c"]) => "a,b,c"
/// (join " " [1 2 3]) => "1 2 3"
///
/// # Safety
///
/// `sep` and `coll` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_join(sep: *mut Value, coll: *mut Value) -> *mut Value {
    let separator = unsafe { get_string_value(sep) }.unwrap_or_default();

    if coll.is_null() {
        return unsafe { rust_string_to_value(String::new()) };
    }

    // Join is a sequence consumer. Walking `seq`/`first`/`rest` keeps
    // vectors, lists, maps, sets, and native lazy sequences on the same
    // contract; count/nth-only loops silently treated a LazySeq as empty.
    let mut current = unsafe { crate::collections::clorus_seq(coll) };
    if unsafe { crate::value::clorus_is_exception(current) } {
        return current;
    }

    let mut parts = Vec::new();
    loop {
        if current.is_null() || unsafe { crate::value::tag_of(current) } == ValueTag::Nil {
            if !current.is_null() {
                unsafe { crate::value::clorus_release(current) };
            }
            break;
        }

        let elem = unsafe { crate::collections::clorus_first(current) };
        if unsafe { crate::value::clorus_is_exception(elem) } {
            unsafe { crate::value::clorus_release(current) };
            return elem;
        }
        parts.push(unsafe { value_to_rust_string(elem) });
        unsafe { crate::value::clorus_release(elem) };

        let rest = unsafe { crate::collections::clorus_rest(current) };
        unsafe { crate::value::clorus_release(current) };
        current = unsafe { crate::collections::clorus_seq(rest) };
        if !rest.is_null() {
            unsafe { crate::value::clorus_release(rest) };
        }
        if unsafe { crate::value::clorus_is_exception(current) } {
            return current;
        }
    }

    unsafe { rust_string_to_value(parts.join(&separator)) }
}

// ============================================================================
// String Predicates
// ============================================================================

/// Check if value is a string
///
/// (string? "hello") => true
/// (string? 42) => false
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_string(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }

    unsafe {
        crate::value::header_of(val).tag() == ValueTag::String
    }
}

/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_string_i32(val: *mut Value) -> i32 {
    if unsafe { clorus_is_string(val) } { 1 } else { 0 }
}

// ============================================================================
// String Comparison
// ============================================================================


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
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_string_data(val: *mut Value) -> *const c_char {
    if val.is_null() {
        return std::ptr::null();
    }

    // Extract string from Value*
    if unsafe { crate::value::header_of(val) }.tag() != ValueTag::String {
        return std::ptr::null();
    }

    let rust_str = unsafe { (*val).as_string() };

    // Convert to C string and leak (caller must manage)
    // This is safe for protocol dispatch where we only read during dispatch
    let c_string = std::ffi::CString::new(rust_str).unwrap();
    c_string.into_raw() as *const c_char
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
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_pr_str(val: *mut Value) -> *mut Value {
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
    unsafe { print_value(val, PrintMode::Readable) }
}

/// Display representation, as `print-str`.
pub(crate) unsafe fn value_to_print_string(val: *mut Value) -> String {
    unsafe { print_value(val, PrintMode::Display) }
}

pub(crate) fn quote_string(s: &str) -> String {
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
pub(crate) unsafe fn print_exception(payload: *mut Value, nested: &mut dyn FnMut(*mut Value) -> String) -> String {
    let field = |key: &str| {
        let key = Value::keyword(key);
        let value = unsafe { crate::map::clorus_map_get(payload, key) };
        unsafe { crate::value::clorus_release(key) };
        value
    };
    let mut parts = Vec::new();
    for key in ["kind", "message", "data", "cause"] {
        let value = field(key);
        if !value.is_null() && unsafe { crate::value::tag_of(value) } != ValueTag::Nil {
            parts.push(format!(":{key} {}", nested(value)));
        }
        unsafe { crate::value::clorus_release(value) };
    }
    format!("#error {{{}}}", parts.join(", "))
}

/// `val` as Clojure prints it on this thread (see crate::printer), for
/// the runtime's own text (error messages, the REPL's echo): a
/// `print-method` method that throws is skipped, and the value printed as
/// the runtime prints it.
pub(crate) unsafe fn print_value(val: *mut Value, mode: PrintMode) -> String {
    match unsafe { crate::printer::print(val, mode) } {
        Ok(text) => text,
        Err(exception) => {
            unsafe { crate::value::clorus_release(exception) };
            unsafe { crate::printer::print_plain(val, mode) }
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
        let mut vec = PersistentVector::empty();
        let s1 = unsafe { rust_string_to_value("hello".to_string()) };
        let s2 = unsafe { rust_string_to_value(" ".to_string()) };
        let s3 = unsafe { rust_string_to_value("world".to_string()) };

        vec = unsafe { PersistentVector::conj(vec, s1) };
        vec = unsafe { PersistentVector::conj(vec, s2) };
        vec = unsafe { PersistentVector::conj(vec, s3) };

        let vec_val = Value::from_ptr(ValueTag::Vector, vec as *mut u8);
        let result = unsafe { clorus_str(vec_val) };

        let result_str = unsafe { value_to_rust_string(result) };
        assert_eq!(result_str, "hello world");

        unsafe { crate::value::clorus_release(result) };
        unsafe { crate::value::clorus_release(vec_val) };
    }

    #[test]
    fn test_subs() {
        let s = unsafe { rust_string_to_value("hello world".to_string()) };

        let result = unsafe { clorus_subs3(s, 0, 5) };
        let result_str = unsafe { value_to_rust_string(result) };
        assert_eq!(result_str, "hello");

        unsafe { crate::value::clorus_release(result) };

        let result2 = unsafe { clorus_subs2(s, 6) };
        let result2_str = unsafe { value_to_rust_string(result2) };
        assert_eq!(result2_str, "world");

        unsafe { crate::value::clorus_release(result2) };
        unsafe { crate::value::clorus_release(s) };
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
    usize::try_from(index).ok().and_then(|i| unsafe { (*this).as_string() }.chars().nth(i)).map(Value::char)
}

/// A number key as a string index: its integer part, as Java's
/// `Number.intValue` gives it; None for a key that is not a number.
unsafe fn number_index(key: *mut Value) -> Option<i64> {
    match if key.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(key) } } {
        ValueTag::Long => Some(unsafe { crate::value::long_of(key) }),
        ValueTag::Double => Some(unsafe { (*key).as_double() } as i64),
        ValueTag::BigInt => Some(crate::bignum::low_bits(unsafe { crate::bignum::as_bigint(key) })),
        ValueTag::Ratio => Some(crate::bignum::low_bits(&unsafe { crate::bignum::as_ratio(key) }.trunc().to_integer())),
        ValueTag::Decimal => Some(crate::bignum::low_bits(&unsafe { crate::decimal::as_decimal(key) }.to_bigint())),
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
        let chars: Vec<*mut Value> = unsafe { (*this).as_string() }.chars().map(Value::char).collect();
        let seq = unsafe { crate::interfaces::list_seq(&chars) };
        crate::value::release_all(chars);
        Ok(seq)
    }
}

impl Counted for StringType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { (*this).as_string() }.chars().count() as i64)
    }
}

impl Indexed for StringType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        Ok(unsafe { char_at(this, index) })
    }
}

impl ILookup for StringType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        Ok(unsafe { number_index(key) }.and_then(|i| unsafe { char_at(this, i) }))
    }
}

impl ContainsKey for StringType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        Ok(unsafe { number_index(key) }.is_some_and(|i| i >= 0 && i < unsafe { (*this).as_string() }.chars().count() as i64))
    }
}
