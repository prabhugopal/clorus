//! The methods of `java.lang.String` that Clojure code calls on strings
//! (`(.indexOf s "x")`, `(.startsWith s "a")`), as Java's: Clorus strings
//! are strings of characters, so indexes and lengths count characters
//! where Java counts UTF-16 units; they agree on text outside the
//! supplementary planes. Regular expressions are Clorus's (see `regex`).

use crate::error::{self, Kind};
use crate::host::{int_arg, string_arg};
use crate::value::{Value, ValueTag};

/// `(.name s args…)` on the string `s`: None when String has no such
/// method taking `args`.
pub(crate) unsafe fn call(s: &str, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
    let chars = || s.chars().collect::<Vec<char>>();
    let count = || s.chars().count() as i64;
    Some(match (name, args) {
        ("length", []) => Value::long(count()),
        ("isEmpty", []) => Value::boolean(s.is_empty()),
        ("isBlank", []) => Value::boolean(s.chars().all(char::is_whitespace)),
        ("charAt", [i]) => {
            let i = unsafe { int_arg(*i) }?;
            match usize::try_from(i).ok().and_then(|i| s.chars().nth(i)) {
                Some(c) => Value::char(c),
                None => error::index(i, count()),
            }
        }
        ("codePointAt", [i]) => {
            let i = unsafe { int_arg(*i) }?;
            match usize::try_from(i).ok().and_then(|i| s.chars().nth(i)) {
                Some(c) => Value::long(c as i64),
                None => error::index(i, count()),
            }
        }
        ("indexOf", [needle]) => Value::long(index_of(&chars(), &unsafe { needle_of(*needle) }?, 0)),
        ("indexOf", [needle, from]) => Value::long(index_of(&chars(), &unsafe { needle_of(*needle) }?, unsafe { int_arg(*from) }?)),
        ("lastIndexOf", [needle]) => Value::long(last_index_of(&chars(), &unsafe { needle_of(*needle) }?, count())),
        ("lastIndexOf", [needle, from]) => {
            Value::long(last_index_of(&chars(), &unsafe { needle_of(*needle) }?, unsafe { int_arg(*from) }?))
        }
        ("substring", [begin]) => substring(&chars(), unsafe { int_arg(*begin) }?, count()),
        ("substring" | "subSequence", [begin, end]) => substring(&chars(), unsafe { int_arg(*begin) }?, unsafe { int_arg(*end) }?),
        ("toUpperCase", []) => Value::string(&s.to_uppercase()),
        ("toLowerCase", []) => Value::string(&s.to_lowercase()),
        // Java's trim removes the control characters and spaces (<= ' ');
        // strip removes whitespace.
        ("trim", []) => Value::string(s.trim_matches(|c: char| c <= ' ')),
        ("strip", []) => Value::string(s.trim()),
        ("stripLeading", []) => Value::string(s.trim_start()),
        ("stripTrailing", []) => Value::string(s.trim_end()),
        ("startsWith", [prefix]) => Value::boolean(s.starts_with(unsafe { string_arg(*prefix) }?)),
        ("startsWith", [prefix, offset]) => {
            let rest: String = s.chars().skip(usize::try_from(unsafe { int_arg(*offset) }?).ok()?).collect();
            Value::boolean(rest.starts_with(unsafe { string_arg(*prefix) }?))
        }
        ("endsWith", [suffix]) => Value::boolean(s.ends_with(unsafe { string_arg(*suffix) }?)),
        ("contains", [part]) => Value::boolean(s.contains(&unsafe { text_of(*part) }?)),
        ("equalsIgnoreCase", [other]) => {
            let other = unsafe { string_arg(*other) };
            Value::boolean(other.is_some_and(|o| s.to_lowercase() == o.to_lowercase()))
        }
        ("compareTo", [other]) => Value::long(compare(s, unsafe { string_arg(*other) }?)),
        ("compareToIgnoreCase", [other]) => Value::long(compare(&s.to_lowercase(), &unsafe { string_arg(*other) }?.to_lowercase())),
        ("concat", [other]) => Value::string(&unsafe { format!("{s}{}", string_arg(*other)?) }),
        ("repeat", [n]) => {
            let n = unsafe { int_arg(*n) }?;
            if n < 0 {
                return Some(error::raise(Kind::IllegalArgument, &format!("count is negative: {n}")));
            }
            Value::string(&s.repeat(n as usize))
        }
        ("replace", [from, to]) => {
            let (from, to) = (unsafe { needle_of(*from) }?, unsafe { needle_of(*to) }?);
            Value::string(&s.replace(&from, &to))
        }
        ("replaceAll", [pattern, replacement]) => (unsafe { replace(s, *pattern, *replacement, usize::MAX) })?,
        ("replaceFirst", [pattern, replacement]) => (unsafe { replace(s, *pattern, *replacement, 1) })?,
        ("matches", [pattern]) => match crate::regex::compile(unsafe { string_arg(*pattern) }?) {
            Ok(pattern) => match pattern.matches_whole(s) {
                Ok(matched) => Value::boolean(matched),
                Err(e) => crate::regex::match_failed(e),
            },
            Err(e) => error::raise(Kind::IllegalArgument, &e),
        },
        ("split", [pattern]) => (unsafe { split(s, *pattern, 0) })?,
        ("split", [pattern, limit]) => (unsafe { split(s, *pattern, int_arg(*limit)?) })?,
        ("hashCode", []) => Value::long(java_hash(s) as i64),
        ("intern" | "toString", []) => Value::string(s),
        ("toCharArray", []) => crate::array::char_array(chars()),
        // Text is UTF-8: its bytes, with no charset or "UTF-8" named.
        ("getBytes", []) => crate::array::byte_array(s.as_bytes()),
        ("getBytes", [charset]) if unsafe { is_utf8(*charset) } => crate::array::byte_array(s.as_bytes()),
        _ => return None,
    })
}

/// A string to look for: a string, a character, or a character's code.
unsafe fn needle_of(val: *mut Value) -> Option<String> {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::String => Some(unsafe { (*val).as_string() }.to_string()),
        ValueTag::Char => Some(unsafe { (*val).as_char() }.to_string()),
        ValueTag::Long => char::from_u32(unsafe { crate::value::long_of(val) } as u32).map(String::from),
        _ => None,
    }
}

/// A string or character's text (a CharSequence argument).
unsafe fn text_of(val: *mut Value) -> Option<String> {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::String => Some(unsafe { (*val).as_string() }.to_string()),
        ValueTag::Char => Some(unsafe { (*val).as_char() }.to_string()),
        _ => None,
    }
}

/// The first index at or after `from` where `needle` starts, or -1.
fn index_of(chars: &[char], needle: &str, from: i64) -> i64 {
    let needle: Vec<char> = needle.chars().collect();
    let from = from.max(0) as usize;
    if from > chars.len() {
        return -1;
    }
    (from..=chars.len().saturating_sub(needle.len()))
        .find(|&i| i + needle.len() <= chars.len() && chars[i..i + needle.len()] == needle[..])
        .map_or(-1, |i| i as i64)
}

/// The last index at or before `from` where `needle` starts, or -1.
fn last_index_of(chars: &[char], needle: &str, from: i64) -> i64 {
    let needle: Vec<char> = needle.chars().collect();
    if from < 0 || needle.len() > chars.len() {
        return -1;
    }
    let last = (chars.len() - needle.len()).min(from as usize);
    (0..=last).rev().find(|&i| chars[i..i + needle.len()] == needle[..]).map_or(-1, |i| i as i64)
}

/// Characters `begin` to `end`, or an index error naming the range.
fn substring(chars: &[char], begin: i64, end: i64) -> *mut Value {
    let length = chars.len() as i64;
    if begin < 0 || end > length || begin > end {
        return error::raise(
            Kind::Index,
            &format!("range [{begin}, {end}) is out of bounds: the string has {length} characters"),
        );
    }
    Value::string(&chars[begin as usize..end as usize].iter().collect::<String>())
}

/// Java's String.compareTo: the difference of the first characters that
/// differ, else of the lengths.
fn compare(a: &str, b: &str) -> i64 {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    a.iter()
        .zip(&b)
        .find(|(x, y)| x != y)
        .map_or(a.len() as i64 - b.len() as i64, |(x, y)| *x as i64 - *y as i64)
}

/// Java's String.hashCode, over UTF-16 units.
fn java_hash(s: &str) -> i32 {
    s.encode_utf16().fold(0i32, |h, unit| h.wrapping_mul(31).wrapping_add(unit as i32))
}

/// The regex the string `pattern` is, or the error it is not one.
unsafe fn regex(pattern: *mut Value) -> Option<Result<crate::regex::Pattern, *mut Value>> {
    Some(crate::regex::compile(unsafe { string_arg(pattern) }?).map_err(|e| error::raise(Kind::IllegalArgument, &e)))
}

/// replaceAll and replaceFirst: at most `limit` matches replaced, with
/// Java's replacement syntax (`$1`, `${name}`, `\$`).
unsafe fn replace(s: &str, pattern: *mut Value, replacement: *mut Value, limit: usize) -> Option<*mut Value> {
    let pattern = match unsafe { regex(pattern) }? {
        Ok(pattern) => pattern,
        Err(e) => return Some(e),
    };
    let replacement = unsafe { string_arg(replacement) }?;
    let replaced = pattern.replace(s, limit, |groups| {
        pattern.expand(replacement, s, groups).map_err(|message| error::raise(Kind::IllegalArgument, &message))
    });
    Some(replaced.map_or_else(|e| e, |out| Value::string(&out)))
}

/// Java's String.split: around matches of `pattern`, at most `limit`
/// parts when positive; trailing empty parts dropped when `limit` is 0; a
/// zero-width match at the start makes no leading empty part.
unsafe fn split(s: &str, pattern: *mut Value, limit: i64) -> Option<*mut Value> {
    let pattern = match unsafe { regex(pattern) }? {
        Ok(pattern) => pattern,
        Err(e) => return Some(e),
    };
    let parts = match pattern.split(s, limit) {
        Ok(parts) => parts,
        Err(e) => return Some(crate::regex::match_failed(e)),
    };
    let strings: Vec<*mut Value> = parts.iter().map(|part| Value::string(part)).collect();
    Some(crate::array::object_array(strings, "String"))
}

/// Whether `charset`, a string, names UTF-8.
unsafe fn is_utf8(charset: *mut Value) -> bool {
    !charset.is_null()
        && unsafe { crate::value::tag_of(charset) } == ValueTag::String
        && unsafe { crate::string::value_to_rust_string(charset) }.eq_ignore_ascii_case("utf-8")
}
