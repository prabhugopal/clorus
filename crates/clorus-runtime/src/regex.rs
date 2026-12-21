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

/// A matcher, as `re-matcher` makes one and Java's `Matcher` is: a
/// pattern over an input, finding one match after another (`.find`, which
/// `re-find` of a matcher calls) or matching the whole input (`.matches`),
/// with the groups of the last match (`.group`, which `re-groups` reads).
/// Positions are in characters.
pub struct Matcher {
    source: String,
    regex: Regex,
    whole: Regex,
    state: std::sync::Mutex<MatchState>,
}

struct MatchState {
    input: String,
    /// Where the last successful match ended (in bytes): where `.find`
    /// searches next.
    last: usize,
    /// The groups of the last match, as byte ranges; None before a match
    /// and after a failed one.
    groups: Option<Vec<Option<(usize, usize)>>>,
}

impl MatchState {
    /// The characters before byte `at`: a position as Clojure code sees it.
    fn chars_to(&self, at: usize) -> i64 {
        self.input[..at].chars().count() as i64
    }

    fn byte_of(&self, chars: i64) -> Option<usize> {
        if chars < 0 {
            return None;
        }
        let chars = chars as usize;
        let count = self.input.chars().count();
        (chars <= count).then(|| self.input.char_indices().nth(chars).map_or(self.input.len(), |(i, _)| i))
    }
}

fn no_match() -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalState, "No match found")
}

impl Matcher {
    fn state(&self) -> std::sync::MutexGuard<'_, MatchState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Java's `find()`: the next match after the last one (one character
    /// on after an empty match).
    fn find(&self) -> bool {
        let mut state = self.state();
        let mut from = state.last;
        if state.groups.as_ref().and_then(|g| g[0]).is_some_and(|(start, end)| start == end) {
            match state.input[from..].chars().next() {
                Some(c) => from += c.len_utf8(),
                None => {
                    state.groups = None;
                    return false;
                }
            }
        }
        let found = ranges(self.regex.captures_at(&state.input, from));
        set(&mut state, found)
    }

    /// The groups of the last match, or the error for none.
    fn groups(&self) -> Result<Vec<Option<(usize, usize)>>, *mut Value> {
        self.state().groups.clone().ok_or_else(no_match)
    }

    /// The `index`th group of the last match: its text, or nil when it did
    /// not take part.
    unsafe fn group(&self, index: i64) -> *mut Value {
        let groups = match self.groups() {
            Ok(groups) => groups,
            Err(e) => return e,
        };
        match usize::try_from(index).ok().and_then(|i| groups.get(i)) {
            Some(Some((start, end))) => Value::string(&self.state().input[*start..*end]),
            Some(None) => Value::nil(),
            None => crate::error::raise(crate::error::Kind::Index, &format!("No group {index}")),
        }
    }

    /// Where the `index`th group of the last match starts (or ends).
    fn position(&self, index: i64, end: bool) -> *mut Value {
        let groups = match self.groups() {
            Ok(groups) => groups,
            Err(e) => return e,
        };
        match usize::try_from(index).ok().and_then(|i| groups.get(i)) {
            Some(Some((s, e))) => Value::long(self.state().chars_to(if end { *e } else { *s })),
            Some(None) => Value::long(-1),
            None => crate::error::raise(crate::error::Kind::Index, &format!("No group {index}")),
        }
    }
}

/// A match's groups as byte ranges, which outlive the borrow of the input.
fn ranges(caps: Option<Captures<'_>>) -> Option<Vec<Option<(usize, usize)>>> {
    caps.map(|caps| (0..caps.len()).map(|i| caps.get(i).map(|m| (m.start(), m.end()))).collect())
}

fn set(state: &mut MatchState, found: Option<Vec<Option<(usize, usize)>>>) -> bool {
    state.groups = found;
    if let Some((_, end)) = state.groups.as_ref().and_then(|g| g[0]) {
        state.last = end;
    }
    state.groups.is_some()
}

impl crate::host::HostObject for Matcher {
    fn class(&self) -> &'static str {
        "Matcher"
    }

    unsafe fn method(&self, this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        use crate::host::{int_arg, string_arg};
        Some(match (name, args) {
            ("find", []) => Value::boolean(self.find()),
            // From a position: as `reset`, then a search from there.
            ("find", [start]) => {
                let start = int_arg(*start)?;
                let mut state = self.state();
                let Some(from) = state.byte_of(start) else {
                    return Some(crate::error::raise(crate::error::Kind::Index, "Illegal start index"));
                };
                let found = ranges(self.regex.captures_at(&state.input, from));
                Value::boolean(set(&mut state, found))
            }
            ("matches", []) => {
                let mut state = self.state();
                let found = ranges(self.whole.captures(&state.input));
                Value::boolean(set(&mut state, found))
            }
            ("lookingAt", []) => {
                let Ok(start) = Regex::new(&format!("^(?:{})", self.source)) else {
                    return Some(Value::boolean(false));
                };
                let mut state = self.state();
                let found = ranges(start.captures(&state.input));
                Value::boolean(set(&mut state, found))
            }
            ("groupCount", []) => Value::long(self.regex.captures_len() as i64 - 1),
            ("group", []) => self.group(0),
            ("group", [i]) => match (int_arg(*i), string_arg(*i)) {
                (Some(i), _) => self.group(i),
                (None, Some(name)) => match self.regex.capture_names().position(|n| n == Some(name)) {
                    Some(i) => self.group(i as i64),
                    None => crate::error::raise(
                        crate::error::Kind::IllegalArgument,
                        &format!("No group with name <{name}>"),
                    ),
                },
                (None, None) => return None,
            },
            ("start", []) => self.position(0, false),
            ("start", [i]) => self.position(int_arg(*i)?, false),
            ("end", []) => self.position(0, true),
            ("end", [i]) => self.position(int_arg(*i)?, true),
            ("reset", []) => {
                let mut state = self.state();
                state.last = 0;
                state.groups = None;
                crate::value::clorus_retain(this);
                this
            }
            ("reset", [input]) => {
                let input = string_arg(*input)?;
                let mut state = self.state();
                *state = MatchState { input: input.to_string(), last: 0, groups: None };
                crate::value::clorus_retain(this);
                this
            }
            _ => return None,
        })
    }

    /// Java's: the pattern, the region and the last match.
    fn text(&self) -> Option<String> {
        let state = self.state();
        let last = state.groups.as_ref().and_then(|g| g[0]).map_or("", |(s, e)| &state.input[s..e]);
        Some(format!(
            "java.util.regex.Matcher[pattern={} region=0,{} lastmatch={last}]",
            self.source,
            state.input.chars().count()
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `(re-matcher re s)`: a matcher of the pattern `re` over the string `s`.
/// Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_re_matcher(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-matcher", pattern, input) {
            Ok((p, s)) => crate::host::host_value(Matcher {
                source: p.source.clone(),
                regex: p.regex.clone(),
                whole: p.whole.clone(),
                state: std::sync::Mutex::new(MatchState { input: s.to_string(), last: 0, groups: None }),
            }),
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

    fn matcher(source: &str, input: &str) -> Matcher {
        let p = compile(source).unwrap();
        Matcher {
            source: p.source,
            regex: p.regex,
            whole: p.whole,
            state: std::sync::Mutex::new(MatchState { input: input.to_string(), last: 0, groups: None }),
        }
    }

    #[test]
    fn finds_as_java_does() {
        let m = matcher("a", "aa");
        assert_eq!((m.find(), m.find(), m.find(), m.find()), (true, true, false, false));
        // An empty match moves the next search on a character.
        let m = matcher("x*", "ab");
        let found: Vec<bool> = (0..4).map(|_| m.find()).collect();
        assert_eq!(found, [true, true, true, false]);
        let m = matcher("é", "aéé");
        m.find();
        let start = m.groups().unwrap()[0].unwrap().0;
        assert_eq!(m.state().chars_to(start), 1);
    }
}
