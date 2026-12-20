//! Regular expressions, as Clojure's: a pattern is a value of its own
//! (`#"a.c"`, `(re-pattern "a.c")`), compiled once, printed as `#"a.c"`
//! and compared by identity. `re-find`, `re-matches` and `re-seq` return a
//! match as a string, or as a vector of the whole match and its groups when
//! the pattern has groups.

use crate::value::{clorus_release, Value, ValueTag};
use regex_lite::{Captures, Regex};

/// A compiled pattern and the source it was compiled from.
pub struct Pattern {
    pub source: String,
    pub regex: Regex,
    /// The same pattern anchored at both ends, for whole-input matches.
    pub whole: Regex,
}

/// Compile `source`, or describe why it is not a valid pattern.
pub fn compile(source: &str) -> Result<Pattern, String> {
    let invalid = |e: regex_lite::Error| format!("Invalid regex {source:?}: {e}");
    let regex = Regex::new(source).map_err(invalid)?;
    let whole = Regex::new(&format!("^(?:{source})$")).map_err(invalid)?;
    Ok(Pattern { source: source.to_string(), regex, whole })
}

/// The pattern `val` holds, if it is one.
pub unsafe fn pattern_of(val: *mut Value) -> Option<&'static Pattern> {
    if val.is_null() || (*val).tag() != ValueTag::Regex {
        return None;
    }
    Some(&*((*val).as_ptr() as *const Pattern))
}

/// Free a pattern when its value is released.
pub unsafe fn release_pattern(ptr: *mut Pattern) {
    if !ptr.is_null() {
        drop(Box::from_raw(ptr));
    }
}

fn pattern_value(pattern: Pattern) -> *mut Value {
    Value::from_ptr(ValueTag::Regex, Box::into_raw(Box::new(pattern)) as *mut u8)
}

unsafe fn string_arg(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || (*val).tag() != ValueTag::String {
        return None;
    }
    Some(std::mem::transmute::<&str, &'static str>((*val).as_string()))
}

unsafe fn type_error(what: &str, val: *mut Value) -> *mut Value {
    let kind = if val.is_null() { crate::error::Kind::Nil } else { crate::error::Kind::Cast };
    crate::error::raise(kind, &format!("{what}, got {}", crate::error::described(val)))
}

/// A match: the matched text, or `[whole group1 ...]` when the pattern has
/// groups (an unmatched group is nil).
pub unsafe fn match_value(caps: &Captures<'_>) -> *mut Value {
    if caps.len() <= 1 {
        return caps.get(0).map_or_else(Value::nil, |m| Value::string(m.as_str()));
    }
    let mut out = crate::vector::clorus_vector_empty();
    for i in 0..caps.len() {
        let group = caps.get(i).map_or_else(Value::nil, |m| Value::string(m.as_str()));
        let next = crate::vector::clorus_vector_conj(out, group);
        clorus_release(out);
        clorus_release(group);
        out = next;
    }
    out
}

/// `(re-pattern s)`: the pattern for source `s`; a pattern is returned as is.
#[no_mangle]
pub extern "C" fn clorus_re_pattern(source: *mut Value) -> *mut Value {
    unsafe {
        if pattern_of(source).is_some() {
            crate::value::clorus_retain(source);
            return source;
        }
        let Some(text) = string_arg(source) else {
            return type_error("re-pattern expects a string", source);
        };
        match compile(text) {
            Ok(pattern) => pattern_value(pattern),
            Err(message) => crate::error::raise(crate::error::Kind::IllegalArgument, &message),
        }
    }
}

/// The pattern and input of a `re-*` call, or the error to return.
unsafe fn pattern_and_input(
    fn_name: &str,
    pattern: *mut Value,
    input: *mut Value,
) -> Result<(&'static Pattern, &'static str), *mut Value> {
    let Some(pattern) = pattern_of(pattern) else {
        return Err(type_error(&format!("{fn_name} expects a regex pattern"), pattern));
    };
    let Some(input) = string_arg(input) else {
        return Err(type_error(&format!("{fn_name} expects a string to match"), input));
    };
    Ok((pattern, input))
}

/// `(re-find re s)`: the first match in `s`, or nil.
#[no_mangle]
pub extern "C" fn clorus_re_find(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-find", pattern, input) {
            Ok((p, s)) => p.regex.captures(s).map_or_else(Value::nil, |caps| match_value(&caps)),
            Err(error) => error,
        }
    }
}

/// `(re-matches re s)`: the match when the whole of `s` matches, or nil.
#[no_mangle]
pub extern "C" fn clorus_re_matches(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-matches", pattern, input) {
            Ok((p, s)) => p.whole.captures(s).map_or_else(Value::nil, |caps| match_value(&caps)),
            Err(error) => error,
        }
    }
}

/// `(re-seq re s)`: the successive matches in `s` as a seq, or nil when
/// there are none.
#[no_mangle]
pub extern "C" fn clorus_re_seq(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-seq", pattern, input) {
            Ok((p, s)) => {
                let mut matches = crate::vector::clorus_vector_empty();
                for caps in p.regex.captures_iter(s) {
                    let m = match_value(&caps);
                    let next = crate::vector::clorus_vector_conj(matches, m);
                    clorus_release(matches);
                    clorus_release(m);
                    matches = next;
                }
                crate::vector_seq::clorus_rest_seq(matches)
            }
            Err(error) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_patterns_are_errors() {
        assert!(compile("a(").is_err());
        assert!(compile("a.c").is_ok());
    }
}
