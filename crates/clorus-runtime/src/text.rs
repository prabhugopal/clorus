//! The string operations of `clojure.string` that need the runtime
//! (`clojure.string` in `stdlib/clojure/string.clr` wraps them), with
//! Clojure's semantics. Indexes count characters, as `subs` and `count` do.

use crate::regex::{match_value, pattern_of};
use crate::value::{clorus_release, Value, ValueTag};

unsafe fn text(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || (*val).tag() != ValueTag::String {
        return None;
    }
    Some(std::mem::transmute::<&str, &'static str>((*val).as_string()))
}

unsafe fn expected(fn_name: &str, what: &str, val: *mut Value) -> *mut Value {
    let kind = if val.is_null() || (*val).tag() == ValueTag::Nil { crate::error::Kind::Nil } else { crate::error::Kind::Cast };
    crate::error::raise(kind, &format!("{fn_name}: expected {what}, got {}", crate::error::described(val)))
}

/// The string argument of `fn_name`, or the error to return.
unsafe fn string_arg(fn_name: &str, val: *mut Value) -> Result<&'static str, *mut Value> {
    text(val).ok_or_else(|| expected(fn_name, "a string", val))
}

/// A string or character argument as text.
unsafe fn string_or_char(fn_name: &str, val: *mut Value) -> Result<String, *mut Value> {
    if !val.is_null() && (*val).tag() == ValueTag::Char {
        return Ok((*val).as_char().to_string());
    }
    string_arg(fn_name, val).map(str::to_string)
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
#[no_mangle]
pub extern "C" fn clorus_text_upper_case(s: *mut Value) -> *mut Value {
    unsafe { Value::string(&try_arg!(string_arg("upper-case", s)).to_uppercase()) }
}

/// `(lower-case s)`
#[no_mangle]
pub extern "C" fn clorus_text_lower_case(s: *mut Value) -> *mut Value {
    unsafe { Value::string(&try_arg!(string_arg("lower-case", s)).to_lowercase()) }
}

/// `(trim s)`, `(triml s)`, `(trimr s)`: `side` is 0 both, 1 left, 2 right.
#[no_mangle]
pub extern "C" fn clorus_text_trim(s: *mut Value, side: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("trim", s));
        let side = if side.is_null() || (*side).tag() != ValueTag::Long { 0 } else { (*side).as_long() };
        Value::string(match side {
            1 => s.trim_start(),
            2 => s.trim_end(),
            _ => s.trim(),
        })
    }
}

/// `(starts-with? s prefix)`, `(ends-with? s suffix)`, `(includes? s sub)`:
/// `which` is 0, 1 or 2.
#[no_mangle]
pub extern "C" fn clorus_text_contains(s: *mut Value, part: *mut Value, which: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("string search", s));
        let part = try_arg!(string_or_char("string search", part));
        let which = if which.is_null() || (*which).tag() != ValueTag::Long { 2 } else { (*which).as_long() };
        Value::boolean(match which {
            0 => s.starts_with(&part),
            1 => s.ends_with(&part),
            _ => s.contains(&part),
        })
    }
}

/// `(index-of s value from)`: the first index at or after `from` where
/// `value` (a string or character) occurs, or nil.
#[no_mangle]
pub extern "C" fn clorus_text_index_of(s: *mut Value, value: *mut Value, from: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("index-of", s));
        let needle = try_arg!(string_or_char("index-of", value));
        let from = if from.is_null() || (*from).tag() != ValueTag::Long { 0 } else { (*from).as_long().max(0) as usize };
        let start = byte_index(s, from);
        s[start..].find(&needle).map_or_else(Value::nil, |b| Value::long(char_index(s, start + b)))
    }
}

/// `(last-index-of s value from)`: the last index at or before `from`
/// (nil: the end) where `value` occurs, or nil.
#[no_mangle]
pub extern "C" fn clorus_text_last_index_of(s: *mut Value, value: *mut Value, from: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("last-index-of", s));
        let needle = try_arg!(string_or_char("last-index-of", value));
        let end = if from.is_null() || (*from).tag() != ValueTag::Long {
            s.len()
        } else {
            let from = (*from).as_long();
            if from < 0 {
                return Value::nil();
            }
            (byte_index(s, from as usize) + needle.len()).min(s.len())
        };
        s[..end].rfind(&needle).map_or_else(Value::nil, |b| Value::long(char_index(s, b)))
    }
}

/// `(split s re limit)`, as Java's `String.split`: with `limit` 0 trailing
/// empty strings are removed; a positive `limit` caps the number of parts;
/// a negative one keeps them all. A leading empty string from a zero-width
/// match at the start is dropped.
#[no_mangle]
pub extern "C" fn clorus_text_split(s: *mut Value, re: *mut Value, limit: *mut Value) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("split", s));
        let Some(pattern) = pattern_of(re) else {
            return expected("split", "a regex pattern", re);
        };
        let limit = if limit.is_null() || (*limit).tag() != ValueTag::Long { 0 } else { (*limit).as_long() };
        let mut parts: Vec<&str> = Vec::new();
        let mut last = 0;
        for m in pattern.regex.find_iter(s) {
            if limit > 0 && parts.len() as i64 == limit - 1 {
                break;
            }
            if m.end() == 0 {
                continue; // zero-width match at the start: no leading ""
            }
            parts.push(&s[last..m.start()]);
            last = m.end();
        }
        parts.push(&s[last..]);
        if limit == 0 {
            while parts.len() > 1 && parts.last() == Some(&"") {
                parts.pop();
            }
            if parts == [""] && !s.is_empty() {
                parts.clear();
            }
        }
        let mut out = crate::vector::clorus_vector_empty();
        for part in parts {
            let v = Value::string(part);
            let next = crate::vector::clorus_vector_conj(out, v);
            clorus_release(out);
            clorus_release(v);
            out = next;
        }
        out
    }
}

/// Expand `$1`, `${name}` and `\$` in a regex replacement, as Java does.
fn expand_replacement(template: &str, caps: &regex_lite::Captures<'_>) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped) => out.push(escaped),
                None => return Err("character to be escaped is missing".to_string()),
            },
            '$' => {
                let mut digits = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    digits.push(*d);
                    chars.next();
                }
                if digits.is_empty() {
                    return Err("Illegal group reference".to_string());
                }
                let group: usize = digits.parse().map_err(|_| "Illegal group reference".to_string())?;
                if group >= caps.len() {
                    return Err(format!("No group {group}"));
                }
                if let Some(m) = caps.get(group) {
                    out.push_str(m.as_str());
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// `(replace s match replacement)` (`all` true) and `replace-first`:
/// `match` is a string or character, replaced literally, or a pattern,
/// whose replacement is a string with `$n` group references or a function
/// of the match.
#[no_mangle]
pub extern "C" fn clorus_text_replace(
    s: *mut Value,
    target: *mut Value,
    replacement: *mut Value,
    all: *mut Value,
) -> *mut Value {
    unsafe {
        let s = try_arg!(string_arg("replace", s));
        let all = all.is_null() || !((*all).tag() == ValueTag::Bool && !(*all).as_bool());
        if let Some(pattern) = pattern_of(target) {
            // A string is a template; anything else is called with the match.
            let template = text(replacement);
            let mut out = String::new();
            let mut last = 0;
            for caps in pattern.regex.captures_iter(s) {
                let m = caps.get(0).expect("whole match");
                out.push_str(&s[last..m.start()]);
                if template.is_none() {
                    let matched = match_value(&caps);
                    let result = crate::function::clorus_function_call(replacement, &matched, 1);
                    clorus_release(matched);
                    if !result.is_null() && (*result).tag() == ValueTag::Exception {
                        return result;
                    }
                    out.push_str(&crate::string::value_to_rust_string(result));
                    clorus_release(result);
                } else {
                    match expand_replacement(template.expect("checked above"), &caps) {
                        Ok(expanded) => out.push_str(&expanded),
                        Err(message) => return crate::error::raise(crate::error::Kind::IllegalArgument, &message),
                    }
                }
                last = m.end();
                if !all {
                    break;
                }
            }
            out.push_str(&s[last..]);
            return Value::string(&out);
        }
        let target = try_arg!(string_or_char("replace", target));
        let replacement = try_arg!(string_or_char("replace", replacement));
        Value::string(&if all { s.replace(&target, &replacement) } else { s.replacen(&target, &replacement, 1) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn strings(v: *mut Value) -> Vec<String> {
        let n = crate::collections::clorus_count(v);
        (0..n)
            .map(|i| {
                let item = crate::collections::clorus_nth(v, i);
                let s = (*item).as_string().to_string();
                clorus_release(item);
                s
            })
            .collect()
    }

    #[test]
    fn split_follows_java() {
        unsafe {
            let re = crate::regex::clorus_re_pattern(Value::string(","));
            let cases: [(&str, i64, &[&str]); 4] = [
                ("a,b,,", 0, &["a", "b"]),
                ("a,b,,", -1, &["a", "b", "", ""]),
                ("a,b,c", 2, &["a", "b,c"]),
                ("", 0, &[""]),
            ];
            for (input, limit, want) in cases {
                let out = clorus_text_split(Value::string(input), re, Value::long(limit));
                assert_eq!(strings(out), want, "{input} {limit}");
            }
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
            assert_eq!((*error).tag(), ValueTag::Exception);
        }
    }

    #[test]
    fn replacement_groups() {
        let re = regex_lite::Regex::new("(a)(b)").unwrap();
        let caps = re.captures("ab").unwrap();
        assert_eq!(expand_replacement("$2$1\\$", &caps).unwrap(), "ba$");
        assert!(expand_replacement("$3", &caps).is_err());
    }
}
