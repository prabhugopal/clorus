//! The string operations of `clojure.string` that need the runtime
//! (`clojure.string` in `stdlib/clojure/string.clrs` wraps them), with
//! Clojure's semantics. Indexes count characters, as `subs` and `count` do.

use crate::regex::{match_value, pattern_of};
use crate::value::{clorus_release, Value, ValueTag};

unsafe fn text(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::String {
        return None;
    }
    Some(unsafe { std::mem::transmute::<&str, &'static str>((*val).as_string()) })
}

unsafe fn expected(fn_name: &str, what: &str, val: *mut Value) -> *mut Value {
    let kind = if val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil { crate::error::Kind::Nil } else { crate::error::Kind::Cast };
    crate::error::raise(kind, &format!("{fn_name}: expected {what}, got {}", crate::error::described(val)))
}

/// The string argument of `fn_name`, or the error to return.
unsafe fn string_arg(fn_name: &str, val: *mut Value) -> Result<&'static str, *mut Value> {
    (unsafe { text(val) }).ok_or_else(|| unsafe { expected(fn_name, "a string", val) })
}

/// A string or character argument as text.
unsafe fn string_or_char(fn_name: &str, val: *mut Value) -> Result<String, *mut Value> {
    if !val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Char {
        return Ok(unsafe { (*val).as_char() }.to_string());
    }
    (unsafe { string_arg(fn_name, val) }).map(str::to_string)
}

fn char_index(s: &str, byte_index: usize) -> i64 {
    s[..byte_index].chars().count() as i64
}

fn byte_index(s: &str, char_index: usize) -> usize {
    s.char_indices().nth(char_index).map_or(s.len(), |(b, _)| b)
}

macro_rules! try_arg {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(error) => return error,
        }
    };
}

/// `(upper-case s)`
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_upper_case(s: *mut Value) -> *mut Value {
    unsafe { Value::string(&try_arg!(string_arg("upper-case", s)).to_uppercase()) }
}

/// `(lower-case s)`
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_lower_case(s: *mut Value) -> *mut Value {
    unsafe { Value::string(&try_arg!(string_arg("lower-case", s)).to_lowercase()) }
}

/// `(trim s)`, `(triml s)`, `(trimr s)`: `side` is 0 both, 1 left, 2 right.
///
/// # Safety
///
/// `s` and `side` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_trim(s: *mut Value, side: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("trim", s));
        let side = if side.is_null() || crate::value::tag_of(side) != ValueTag::Long { 0 } else { crate::value::long_of(side) };
        Value::string(match side {
            1 => s.trim_start(),
            2 => s.trim_end(),
            _ => s.trim(),
        })
    }
}

/// `(starts-with? s prefix)`, `(ends-with? s suffix)`, `(includes? s sub)`:
/// `which` is 0, 1 or 2.
///
/// # Safety
///
/// `s`, `part` and `which` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_contains(s: *mut Value, part: *mut Value, which: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("string search", s));
        let part = try_arg!(string_or_char("string search", part));
        let which = if which.is_null() || crate::value::tag_of(which) != ValueTag::Long { 2 } else { crate::value::long_of(which) };
        Value::boolean(match which {
            0 => s.starts_with(&part),
            1 => s.ends_with(&part),
            _ => s.contains(&part),
        })
    }
}

/// `(index-of s value from)`: the first index at or after `from` where
/// `value` (a string or character) occurs, or nil.
///
/// # Safety
///
/// `s`, `value` and `from` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_index_of(s: *mut Value, value: *mut Value, from: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("index-of", s));
        let needle = try_arg!(string_or_char("index-of", value));
        let from = if from.is_null() || crate::value::tag_of(from) != ValueTag::Long { 0 } else { crate::value::long_of(from).max(0) as usize };
        let start = byte_index(s, from);
        s[start..].find(&needle).map_or_else(Value::nil, |b| Value::long(char_index(s, start + b)))
    }
}

/// `(last-index-of s value from)`: the last index at or before `from`
/// (nil: the end) where `value` occurs, or nil.
///
/// # Safety
///
/// `s`, `value` and `from` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_last_index_of(s: *mut Value, value: *mut Value, from: *mut Value) -> *mut Value {
    let s = unsafe { try_arg!(string_arg("last-index-of", s)) };
    let needle = unsafe { try_arg!(string_or_char("last-index-of", value)) };
    let end = if from.is_null() || unsafe { crate::value::tag_of(from) } != ValueTag::Long {
        s.len()
    } else {
        let from = unsafe { crate::value::long_of(from) };
        if from < 0 {
            return Value::nil();
        }
        (byte_index(s, from as usize) + needle.len()).min(s.len())
    };
    s[..end].rfind(&needle).map_or_else(Value::nil, |b| Value::long(char_index(s, b)))
}

/// `(split s re limit)`, as Java's `String.split`: with `limit` 0 trailing
/// empty strings are removed; a positive `limit` caps the number of parts;
/// a negative one keeps them all. A leading empty string from a zero-width
/// match at the start is dropped.
///
/// # Safety
///
/// `s`, `re` and `limit` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_split(s: *mut Value, re: *mut Value, limit: *mut Value) -> *mut Value {
    let s = unsafe { try_arg!(string_arg("split", s)) };
    let Some(pattern) = (unsafe { pattern_of(re) }) else {
        return unsafe { expected("split", "a regex pattern", re) };
    };
    let limit = if limit.is_null() || unsafe { crate::value::tag_of(limit) } != ValueTag::Long { 0 } else { unsafe { crate::value::long_of(limit) } };
    let parts = match pattern.split(s, limit) {
        Ok(parts) => parts,
        Err(e) => return crate::regex::match_failed(e),
    };
    let mut out = crate::vector::clorus_vector_empty();
    for part in parts {
        let v = Value::string(part);
        let next = unsafe { crate::vector::clorus_vector_conj(out, v) };
        unsafe { clorus_release(out) };
        unsafe { clorus_release(v) };
        out = next;
    }
    out
}

/// `(replace s match replacement)` (`all` true) and `replace-first`:
/// `match` is a string or character, replaced literally, or a pattern,
/// whose replacement is a string with `$n` group references or a function
/// of the match.
///
/// # Safety
///
/// `s`, `target`, `replacement` and `all` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_text_replace(
    s: *mut Value,
    target: *mut Value,
    replacement: *mut Value,
    all: *mut Value,
) -> *mut Value {
    let s = unsafe { try_arg!(string_arg("replace", s)) };
    let all = all.is_null() || !(unsafe { crate::value::tag_of(all) } == ValueTag::Bool && !unsafe { (*all).as_bool() });
    if let Some(pattern) = unsafe { pattern_of(target) } {
        // A string is a template; anything else is called with the match.
        let template = unsafe { text(replacement) };
        let limit = if all { usize::MAX } else { 1 };
        let replaced = pattern.replace(s, limit, |groups| match template {
            Some(template) => pattern
                .expand(template, s, groups)
                .map_err(|message| crate::error::raise(crate::error::Kind::IllegalArgument, &message)),
            None => {
                let matched = unsafe { match_value(s, groups) };
                let result = unsafe { crate::function::clorus_function_call(replacement, &matched, 1) };
                unsafe { clorus_release(matched) };
                if !result.is_null() && unsafe { crate::value::tag_of(result) } == ValueTag::Exception {
                    return Err(result);
                }
                let text = unsafe { crate::string::value_to_rust_string(result) };
                unsafe { clorus_release(result) };
                Ok(text)
            }
        });
        return replaced.map_or_else(|e| e, |out| Value::string(&out));
    }
    let target = unsafe { try_arg!(string_or_char("replace", target)) };
    let replacement = unsafe { try_arg!(string_or_char("replace", replacement)) };
    Value::string(&if all { s.replace(&target, &replacement) } else { s.replacen(&target, &replacement, 1) })
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn strings(v: *mut Value) -> Vec<String> {
        let n = unsafe { crate::collections::clorus_count(v) };
        (0..n)
            .map(|i| {
                let item = crate::collections::clorus_nth(v, i);
                let s = unsafe { (*item).as_string() }.to_string();
                unsafe { clorus_release(item) };
                s
            })
            .collect()
    }

    #[test]
    fn split_follows_java() {
        let re = unsafe { crate::regex::clorus_re_pattern(Value::string(",")) };
        let cases: [(&str, i64, &[&str]); 4] = [
            ("a,b,,", 0, &["a", "b"]),
            ("a,b,,", -1, &["a", "b", "", ""]),
            ("a,b,c", 2, &["a", "b,c"]),
            ("", 0, &[""]),
        ];
        for (input, limit, want) in cases {
            let out = unsafe { clorus_text_split(Value::string(input), re, Value::long(limit)) };
            unsafe { assert_eq!(strings(out), want, "{input} {limit}"); }
        }
    }

    #[test]
    fn case_and_trim() {
        unsafe {
            let s = Value::string("  aBc ");
            assert_eq!((*clorus_text_upper_case(s)).as_string(), "  ABC ");
            assert_eq!((*clorus_text_lower_case(s)).as_string(), "  abc ");
            assert_eq!((*clorus_text_trim(s, Value::long(0))).as_string(), "aBc");
            assert_eq!((*clorus_text_trim(s, Value::long(1))).as_string(), "aBc ");
            assert_eq!((*clorus_text_trim(s, Value::long(2))).as_string(), "  aBc");
            let error = clorus_text_upper_case(Value::long(1));
            assert_eq!(crate::value::tag_of(error), ValueTag::Exception);
        }
    }
}
