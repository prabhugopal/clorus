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
            let i = int_arg(*i)?;
            match usize::try_from(i).ok().and_then(|i| s.chars().nth(i)) {
                Some(c) => Value::char(c),
                None => error::index(i, count()),
            }
        }
        ("codePointAt", [i]) => {
            let i = int_arg(*i)?;
            match usize::try_from(i).ok().and_then(|i| s.chars().nth(i)) {
                Some(c) => Value::long(c as i64),
                None => error::index(i, count()),
            }
        }
        ("indexOf", [needle]) => Value::long(index_of(&chars(), &needle_of(*needle)?, 0)),
        ("indexOf", [needle, from]) => Value::long(index_of(&chars(), &needle_of(*needle)?, int_arg(*from)?)),
        ("lastIndexOf", [needle]) => Value::long(last_index_of(&chars(), &needle_of(*needle)?, count())),
        ("lastIndexOf", [needle, from]) => {
            Value::long(last_index_of(&chars(), &needle_of(*needle)?, int_arg(*from)?))
        }
        ("substring", [begin]) => substring(&chars(), int_arg(*begin)?, count()),
        ("substring" | "subSequence", [begin, end]) => substring(&chars(), int_arg(*begin)?, int_arg(*end)?),
        ("toUpperCase", []) => Value::string(&s.to_uppercase()),
        ("toLowerCase", []) => Value::string(&s.to_lowercase()),
        // Java's trim removes the control characters and spaces (<= ' ');
        // strip removes whitespace.
        ("trim", []) => Value::string(s.trim_matches(|c: char| c <= ' ')),
        ("strip", []) => Value::string(s.trim()),
        ("stripLeading", []) => Value::string(s.trim_start()),
        ("stripTrailing", []) => Value::string(s.trim_end()),
        ("startsWith", [prefix]) => Value::boolean(s.starts_with(string_arg(*prefix)?)),
        ("startsWith", [prefix, offset]) => {
            let rest: String = s.chars().skip(usize::try_from(int_arg(*offset)?).ok()?).collect();
            Value::boolean(rest.starts_with(string_arg(*prefix)?))
        }
        ("endsWith", [suffix]) => Value::boolean(s.ends_with(string_arg(*suffix)?)),
        ("contains", [part]) => Value::boolean(s.contains(&text_of(*part)?)),
        ("equalsIgnoreCase", [other]) => {
            let other = string_arg(*other);
            Value::boolean(other.is_some_and(|o| s.to_lowercase() == o.to_lowercase()))
        }
        ("compareTo", [other]) => Value::long(compare(s, string_arg(*other)?)),
        ("compareToIgnoreCase", [other]) => Value::long(compare(&s.to_lowercase(), &string_arg(*other)?.to_lowercase())),
        ("concat", [other]) => Value::string(&format!("{s}{}", string_arg(*other)?)),
        ("repeat", [n]) => {
            let n = int_arg(*n)?;
            if n < 0 {
                return Some(error::raise(Kind::IllegalArgument, &format!("count is negative: {n}")));
            }
            Value::string(&s.repeat(n as usize))
        }
        ("replace", [from, to]) => match (needle_of(*from)?, needle_of(*to)?) {
            (from, to) => Value::string(&s.replace(&from, &to)),
        },
        ("replaceAll", [pattern, replacement]) => replace(s, *pattern, *replacement, usize::MAX)?,
        ("replaceFirst", [pattern, replacement]) => replace(s, *pattern, *replacement, 1)?,
        ("matches", [pattern]) => match crate::regex::compile(string_arg(*pattern)?) {
            Ok(pattern) => Value::boolean(pattern.whole.is_match(s)),
            Err(e) => error::raise(Kind::IllegalArgument, &e),
        },
        ("split", [pattern]) => split(s, *pattern, 0)?,
        ("split", [pattern, limit]) => split(s, *pattern, int_arg(*limit)?)?,
        ("hashCode", []) => Value::long(java_hash(s) as i64),
        ("intern" | "toString", []) => Value::string(s),
        ("toCharArray", []) => crate::array::char_array(chars()),
        // Text is UTF-8: its bytes, with no charset or "UTF-8" named.
        ("getBytes", []) => crate::array::byte_array(s.as_bytes()),
        ("getBytes", [charset]) if is_utf8(*charset) => crate::array::byte_array(s.as_bytes()),
        _ => return None,
    })
}

/// A string to look for: a string, a character, or a character's code.
unsafe fn needle_of(val: *mut Value) -> Option<String> {
    match (*val).tag() {
        ValueTag::String => Some((*val).as_string().to_string()),
        ValueTag::Char => Some((*val).as_char().to_string()),
        ValueTag::Long => char::from_u32((*val).as_long() as u32).map(String::from),
        _ => None,
    }
}

/// A string or character's text (a CharSequence argument).
unsafe fn text_of(val: *mut Value) -> Option<String> {
    match (*val).tag() {
        ValueTag::String => Some((*val).as_string().to_string()),
        ValueTag::Char => Some((*val).as_char().to_string()),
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
    Some(crate::regex::compile(string_arg(pattern)?).map_err(|e| error::raise(Kind::IllegalArgument, &e)))
}

/// replaceAll and replaceFirst: at most `limit` matches replaced, with
/// Java's replacement syntax (`$1`, `${name}`, `\$`).
unsafe fn replace(s: &str, pattern: *mut Value, replacement: *mut Value, limit: usize) -> Option<*mut Value> {
    let pattern = match regex(pattern)? {
        Ok(pattern) => pattern,
        Err(e) => return Some(e),
    };
    let replacement: Vec<char> = string_arg(replacement)?.chars().collect();
    let mut out = String::new();
    let mut last = 0;
    for captures in pattern.regex.captures_iter(s).take(limit) {
        let whole = captures.get(0).expect("group 0");
        out.push_str(&s[last..whole.start()]);
        let mut i = 0;
        while i < replacement.len() {
            match replacement[i] {
                '\\' if i + 1 < replacement.len() => {
                    out.push(replacement[i + 1]);
                    i += 2;
                }
                '$' if i + 1 < replacement.len() && replacement[i + 1] == '{' => {
                    let end = replacement[i..].iter().position(|&c| c == '}').map(|p| p + i)?;
                    let name: String = replacement[i + 2..end].iter().collect();
                    match captures.name(&name) {
                        Some(group) => out.push_str(group.as_str()),
                        None => {
                            return Some(error::raise(Kind::IllegalArgument, &format!("no group named {name}")))
                        }
                    }
                    i = end + 1;
                }
                '$' if i + 1 < replacement.len() && replacement[i + 1].is_ascii_digit() => {
                    let digits: String = replacement[i + 1..].iter().take_while(|c| c.is_ascii_digit()).collect();
                    let group: usize = digits.parse().ok()?;
                    if group >= captures.len() {
                        return Some(error::raise(Kind::Index, &format!("no group {group}")));
                    }
                    out.push_str(captures.get(group).map_or("", |m| m.as_str()));
                    i += 1 + digits.len();
                }
                '$' | '\\' => {
                    return Some(error::raise(Kind::IllegalArgument, "illegal replacement: a trailing $ or \\"))
                }
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        last = whole.end();
    }
    out.push_str(&s[last..]);
    Some(Value::string(&out))
}

/// Java's String.split: around matches of `pattern`, at most `limit`
/// parts when positive; trailing empty parts dropped when `limit` is 0; a
/// zero-width match at the start makes no leading empty part.
unsafe fn split(s: &str, pattern: *mut Value, limit: i64) -> Option<*mut Value> {
    let pattern = match regex(pattern)? {
        Ok(pattern) => pattern,
        Err(e) => return Some(e),
    };
    let mut parts: Vec<&str> = Vec::new();
    let mut last = 0;
    if !s.is_empty() {
        for m in pattern.regex.find_iter(s) {
            if limit > 0 && parts.len() as i64 == limit - 1 {
                break;
            }
            if m.end() == 0 {
                continue;
            }
            parts.push(&s[last..m.start()]);
            last = m.end();
        }
    }
    parts.push(&s[last..]);
    if limit == 0 {
        while parts.len() > 1 && parts.last() == Some(&"") {
            parts.pop();
        }
        if s.is_empty() {
            parts = vec![""];
        }
    }
    let strings: Vec<*mut Value> = parts.iter().map(|part| Value::string(part)).collect();
    Some(crate::array::object_array(strings, "String"))
}

/// Whether `charset`, a string, names UTF-8.
unsafe fn is_utf8(charset: *mut Value) -> bool {
    !charset.is_null()
        && (*charset).tag() == ValueTag::String
        && crate::string::value_to_rust_string(charset).eq_ignore_ascii_case("utf-8")
}
