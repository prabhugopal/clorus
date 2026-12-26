//! Regular expressions, as Clojure's: a pattern is a value of its own
//! (`#"a.c"`, `(re-pattern "a.c")`), compiled once, printed as `#"a.c"`
//! and compared by identity. `re-find`, `re-matches` and `re-seq` return a
//! match as a string, or as a vector of the whole match and its groups when
//! the pattern has groups.

use crate::value::{clorus_release, Value, ValueTag};
use fancy_regex::Regex;

/// A match's groups, as byte ranges of the input: the whole match first,
/// then each group (None when it took no part).
pub type Groups = Vec<Option<(usize, usize)>>;

/// A compiled pattern and the source it was compiled from. Patterns are
/// Java's (Clojure's): with look-around, backreferences, possessive and
/// atomic groups, and `\Q…\E` quoting.
pub struct Pattern {
    pub source: String,
    regex: Regex,
    /// The same pattern anchored at both ends, for whole-input matches.
    whole: Regex,
}

/// Compile `source`, or describe why it is not a valid pattern.
pub fn compile(source: &str) -> Result<Pattern, String> {
    let invalid = |e: fancy_regex::Error| format!("Invalid regex {source:?}: {e}");
    let translated = java_syntax(source);
    let regex = Regex::new(&translated).map_err(invalid)?;
    let whole = Regex::new(&format!("^(?:{translated})$")).map_err(invalid)?;
    Ok(Pattern { source: source.to_string(), regex, whole })
}

/// Java's pattern syntax that the engine reads differently: `\Q…\E`
/// quotes the text between (to the end when there is no `\E`), which here
/// is each character escaped.
fn java_syntax(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("\\Q") {
        // A `\Q` preceded by an odd number of backslashes is a quoted `Q`.
        let backslashes = rest[..at].chars().rev().take_while(|&c| c == '\\').count();
        if backslashes % 2 == 1 {
            out.push_str(&rest[..at + 2]);
            rest = &rest[at + 2..];
            continue;
        }
        out.push_str(&rest[..at]);
        let quoted = &rest[at + 2..];
        let (literal, after) = match quoted.find("\\E") {
            Some(end) => (&quoted[..end], &quoted[end + 2..]),
            None => (quoted, ""),
        };
        out.push_str(&fancy_regex::escape(literal));
        rest = after;
    }
    out.push_str(rest);
    out
}

fn engine_error(e: fancy_regex::Error) -> String {
    format!("Regex match failed: {e}")
}

fn groups_of(caps: &fancy_regex::Captures<'_, str>) -> Groups {
    (0..caps.len()).map(|i| caps.get(i).map(|m| (m.start(), m.end()))).collect()
}

impl Pattern {
    /// The first match in `s` at or after byte `from`.
    pub fn find_at(&self, s: &str, from: usize) -> Result<Option<Groups>, String> {
        self.regex.captures_from_pos(s, from).map(|caps| caps.as_ref().map(groups_of)).map_err(engine_error)
    }

    /// The match of the whole of `s`.
    pub fn whole_match(&self, s: &str) -> Result<Option<Groups>, String> {
        self.whole.captures(s).map(|caps| caps.as_ref().map(groups_of)).map_err(engine_error)
    }

    /// Whether the whole of `s` matches.
    pub fn matches_whole(&self, s: &str) -> Result<bool, String> {
        self.whole.is_match(s).map_err(engine_error)
    }

    /// The successive matches in `s`, as Java's `find` gives them (an empty
    /// match moves the next search on a character).
    pub fn all(&self, s: &str) -> Result<Vec<Groups>, String> {
        self.regex.captures_iter(s).map(|caps| caps.map(|c| groups_of(&c)).map_err(engine_error)).collect()
    }

    /// The number of groups, not counting the whole match.
    pub fn group_count(&self) -> usize {
        self.regex.captures_len() - 1
    }

    /// The index of the group named `name`.
    pub fn group_named(&self, name: &str) -> Option<usize> {
        self.regex.capture_names().position(|n| n == Some(name))
    }

    /// Java's `Matcher.appendReplacement` expansion of `template` for one
    /// match: `$n` and `${name}` are groups (an unmatched one is empty), `\x`
    /// is `x`.
    pub fn expand(&self, template: &str, s: &str, groups: &Groups) -> Result<String, String> {
        let text = |i: usize| groups.get(i).copied().flatten().map_or("", |(a, b)| &s[a..b]);
        let chars: Vec<char> = template.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '\\' if i + 1 < chars.len() => {
                    out.push(chars[i + 1]);
                    i += 2;
                }
                '$' if i + 1 < chars.len() && chars[i + 1] == '{' => {
                    let end = chars[i..].iter().position(|&c| c == '}').map(|p| p + i);
                    let Some(end) = end else { return Err("named capturing group is missing trailing '}'".into()) };
                    let name: String = chars[i + 2..end].iter().collect();
                    let Some(group) = self.group_named(&name) else {
                        return Err(format!("No group with name {{{name}}}"));
                    };
                    out.push_str(text(group));
                    i = end + 1;
                }
                '$' if i + 1 < chars.len() && chars[i + 1].is_ascii_digit() => {
                    // Java reads the longest group number that exists.
                    let mut group = chars[i + 1].to_digit(10).unwrap_or(0) as usize;
                    if group > self.group_count() {
                        return Err(format!("No group {group}"));
                    }
                    let mut j = i + 2;
                    while j < chars.len() {
                        let Some(d) = chars[j].to_digit(10) else { break };
                        let longer = group * 10 + d as usize;
                        if longer > self.group_count() {
                            break;
                        }
                        group = longer;
                        j += 1;
                    }
                    out.push_str(text(group));
                    i = j;
                }
                '\\' | '$' => return Err("character to be escaped is missing".into()),
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        Ok(out)
    }

    /// `s` with at most `limit` matches replaced: by `replacement`'s
    /// expansion, or by what `each` gives for a match (an error stops it).
    pub fn replace(
        &self,
        s: &str,
        limit: usize,
        mut each: impl FnMut(&Groups) -> Result<String, *mut Value>,
    ) -> Result<String, *mut Value> {
        let matches = self.all(s).map_err(match_failed)?;
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for groups in matches.iter().take(limit) {
            let (start, end) = groups[0].expect("a match has its whole");
            out.push_str(&s[last..start]);
            out.push_str(&each(groups)?);
            last = end;
        }
        out.push_str(&s[last..]);
        Ok(out)
    }

    /// `s` split around its matches, as Java's `String.split(re, limit)`:
    /// `s` itself when nothing matches; at most `limit` parts when it is
    /// positive; trailing empty parts dropped when it is 0 (so `",,"` has
    /// none); and no empty first part for a match of nothing at the start.
    pub fn split<'s>(&self, s: &'s str, limit: i64) -> Result<Vec<&'s str>, String> {
        let mut parts = Vec::new();
        let mut last = 0;
        for groups in self.all(s)? {
            if limit > 0 && parts.len() as i64 == limit - 1 {
                break;
            }
            let (start, end) = groups[0].expect("a match has its whole");
            if end == 0 {
                continue;
            }
            parts.push(&s[last..start]);
            last = end;
        }
        if parts.is_empty() {
            return Ok(vec![s]);
        }
        parts.push(&s[last..]);
        if limit == 0 {
            while parts.last() == Some(&"") {
                parts.pop();
            }
        }
        Ok(parts)
    }
}

/// The error a failed match raises: the engine gave up (too much
/// backtracking).
pub fn match_failed(message: String) -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalState, &message)
}

/// The pattern `val` holds, if it is one.
pub(crate) unsafe fn pattern_of(val: *mut Value) -> Option<&'static Pattern> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::Regex {
        return None;
    }
    Some(unsafe { &*((*val).as_ptr() as *const Pattern) })
}

/// Free a pattern when its value is released.
pub(crate) unsafe fn release_pattern(ptr: *mut Pattern) {
    if !ptr.is_null() {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

fn pattern_value(pattern: Pattern) -> *mut Value {
    Value::from_ptr(ValueTag::Regex, Box::into_raw(Box::new(pattern)) as *mut u8)
}

unsafe fn string_arg(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::String {
        return None;
    }
    Some(unsafe { std::mem::transmute::<&str, &'static str>((*val).as_string()) })
}

unsafe fn type_error(what: &str, val: *mut Value) -> *mut Value {
    let kind = if val.is_null() { crate::error::Kind::Nil } else { crate::error::Kind::Cast };
    crate::error::raise(kind, &format!("{what}, got {}", crate::error::described(val)))
}

/// A match in `s`: the matched text, or `[whole group1 ...]` when the
/// pattern has groups (an unmatched group is nil).
pub(crate) unsafe fn match_value(s: &str, groups: &Groups) -> *mut Value {
    let text = |g: &Option<(usize, usize)>| g.map_or_else(Value::nil, |(a, b)| Value::string(&s[a..b]));
    if groups.len() <= 1 {
        return groups.first().map_or_else(Value::nil, text);
    }
    let mut out = crate::vector::clorus_vector_empty();
    for group in groups {
        let group = text(group);
        let next = unsafe { crate::vector::clorus_vector_conj(out, group) };
        unsafe { clorus_release(out) };
        unsafe { clorus_release(group) };
        out = next;
    }
    out
}

/// `(re-pattern s)`: the pattern for source `s`; a pattern is returned as is.
///
/// # Safety
///
/// `source` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_re_pattern(source: *mut Value) -> *mut Value {
    if unsafe { pattern_of(source) }.is_some() {
        unsafe { crate::value::clorus_retain(source) };
        return source;
    }
    let Some(text) = (unsafe { string_arg(source) }) else {
        return unsafe { type_error("re-pattern expects a string", source) };
    };
    match compile(text) {
        Ok(pattern) => pattern_value(pattern),
        Err(message) => crate::error::raise(crate::error::Kind::IllegalArgument, &message),
    }
}

/// The pattern and input of a `re-*` call, or the error to return.
unsafe fn pattern_and_input(
    fn_name: &str,
    pattern: *mut Value,
    input: *mut Value,
) -> Result<(&'static Pattern, &'static str), *mut Value> {
    let Some(pattern) = (unsafe { pattern_of(pattern) }) else {
        return Err(unsafe { type_error(&format!("{fn_name} expects a regex pattern"), pattern) });
    };
    let Some(input) = (unsafe { string_arg(input) }) else {
        return Err(unsafe { type_error(&format!("{fn_name} expects a string to match"), input) });
    };
    Ok((pattern, input))
}

/// `(re-find re s)`: the first match in `s`, or nil.
///
/// # Safety
///
/// `pattern` and `input` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_re_find(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-find", pattern, input) {
            Ok((p, s)) => match p.find_at(s, 0) {
                Ok(found) => found.map_or_else(Value::nil, |groups| match_value(s, &groups)),
                Err(e) => match_failed(e),
            },
            Err(error) => error,
        }
    }
}

/// `(re-matches re s)`: the match when the whole of `s` matches, or nil.
///
/// # Safety
///
/// `pattern` and `input` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_re_matches(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-matches", pattern, input) {
            Ok((p, s)) => match p.whole_match(s) {
                Ok(found) => found.map_or_else(Value::nil, |groups| match_value(s, &groups)),
                Err(e) => match_failed(e),
            },
            Err(error) => error,
        }
    }
}

/// `(re-seq re s)`: the successive matches in `s` as a seq, or nil when
/// there are none.
///
/// # Safety
///
/// `pattern` and `input` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_re_seq(pattern: *mut Value, input: *mut Value) -> *mut Value {
    match unsafe { pattern_and_input("re-seq", pattern, input) } {
        Ok((p, s)) => {
            let all = match p.all(s) {
                Ok(all) => all,
                Err(e) => return match_failed(e),
            };
            let mut matches = crate::vector::clorus_vector_empty();
            for groups in &all {
                let m = unsafe { match_value(s, groups) };
                let next = unsafe { crate::vector::clorus_vector_conj(matches, m) };
                unsafe { clorus_release(matches) };
                unsafe { clorus_release(m) };
                matches = next;
            }
            unsafe { crate::vector_seq::clorus_rest_seq(matches) }
        }
        Err(error) => error,
    }
}

/// A matcher, as `re-matcher` makes one and Java's `Matcher` is: a
/// pattern over an input, finding one match after another (`.find`, which
/// `re-find` of a matcher calls) or matching the whole input (`.matches`),
/// with the groups of the last match (`.group`, which `re-groups` reads).
/// Positions are in characters.
pub struct Matcher {
    pattern: Pattern,
    state: std::sync::Mutex<MatchState>,
}

struct MatchState {
    input: String,
    /// Where the last successful match ended (in bytes): where `.find`
    /// searches next.
    last: usize,
    /// The groups of the last match, as byte ranges; None before a match
    /// and after a failed one.
    groups: Option<Groups>,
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
        match self.pattern.find_at(&state.input, from) {
            Ok(found) => set(&mut state, found),
            Err(_) => set(&mut state, None),
        }
    }

    /// The groups of the last match, or the error for none.
    fn groups(&self) -> Result<Groups, *mut Value> {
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

fn set(state: &mut MatchState, found: Option<Groups>) -> bool {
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
                let start = unsafe { int_arg(*start) }?;
                let mut state = self.state();
                let Some(from) = state.byte_of(start) else {
                    return Some(crate::error::raise(crate::error::Kind::Index, "Illegal start index"));
                };
                match self.pattern.find_at(&state.input, from) {
                    Ok(found) => Value::boolean(set(&mut state, found)),
                    Err(e) => match_failed(e),
                }
            }
            ("matches", []) => {
                let mut state = self.state();
                match self.pattern.whole_match(&state.input) {
                    Ok(found) => Value::boolean(set(&mut state, found)),
                    Err(e) => match_failed(e),
                }
            }
            // A match that starts at the start of the input.
            ("lookingAt", []) => {
                let mut state = self.state();
                match self.pattern.find_at(&state.input, 0) {
                    Ok(found) => {
                        let found = found.filter(|groups| groups[0].is_some_and(|(start, _)| start == 0));
                        Value::boolean(set(&mut state, found))
                    }
                    Err(e) => match_failed(e),
                }
            }
            ("groupCount", []) => Value::long(self.pattern.group_count() as i64),
            ("group", []) => unsafe { self.group(0) },
            ("group", [i]) => match (unsafe { int_arg(*i) }, unsafe { string_arg(*i) }) {
                (Some(i), _) => unsafe { self.group(i) },
                (None, Some(name)) => match self.pattern.group_named(name) {
                    Some(i) => unsafe { self.group(i as i64) },
                    None => crate::error::raise(
                        crate::error::Kind::IllegalArgument,
                        &format!("No group with name <{name}>"),
                    ),
                },
                (None, None) => return None,
            },
            ("start", []) => self.position(0, false),
            ("start", [i]) => self.position(unsafe { int_arg(*i) }?, false),
            ("end", []) => self.position(0, true),
            ("end", [i]) => self.position(unsafe { int_arg(*i) }?, true),
            ("reset", []) => {
                let mut state = self.state();
                state.last = 0;
                state.groups = None;
                unsafe { crate::value::clorus_retain(this) };
                this
            }
            ("reset", [input]) => {
                let input = unsafe { string_arg(*input) }?;
                let mut state = self.state();
                *state = MatchState { input: input.to_string(), last: 0, groups: None };
                unsafe { crate::value::clorus_retain(this) };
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
            self.pattern.source,
            state.input.chars().count()
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `(re-matcher re s)`: a matcher of the pattern `re` over the string `s`.
/// Borrows its arguments.
///
/// # Safety
///
/// `pattern` and `input` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_re_matcher(pattern: *mut Value, input: *mut Value) -> *mut Value {
    unsafe {
        match pattern_and_input("re-matcher", pattern, input) {
            Ok((p, s)) => crate::host::host_value(Matcher {
                pattern: Pattern { source: p.source.clone(), regex: p.regex.clone(), whole: p.whole.clone() },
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

    #[test]
    fn reads_java_syntax() {
        // Look-around, backreferences and possessive repeats, as Java's.
        let p = compile("^([vV]|#|('.)|([+-]?\\d+)|(?=,))").unwrap();
        assert!(p.find_at(",x", 0).unwrap().is_some());
        assert!(compile("(a)\\1").unwrap().matches_whole("aa").unwrap());
        assert!(!compile("a*+a").unwrap().matches_whole("aaa").unwrap());
        // \Q...\E quotes; an escaped \Q does not.
        // As Java's, a repeat after \\E repeats the last character quoted.
        assert!(compile("\\Qa.b*\\E+").unwrap().matches_whole("a.b**").unwrap());
        assert!(!compile("\\Qa.b\\E").unwrap().matches_whole("axb").unwrap());
        assert!(compile("\\Q(x").unwrap().matches_whole("(x").unwrap());
        assert!(compile("\\\\Q").unwrap().matches_whole("\\Q").unwrap());
    }

    #[test]
    fn expands_replacements_as_java() {
        let p = compile("(a)(b)(?<n>c)").unwrap();
        let groups = p.find_at("abc", 0).unwrap().unwrap();
        assert_eq!(p.expand("$2$1\\$${n}", "abc", &groups).unwrap(), "ba$c");
        // $31 is group 3 and a 1, as there is no group 31.
        assert_eq!(p.expand("$31", "abc", &groups).unwrap(), "c1");
        assert!(p.expand("$4", "abc", &groups).is_err());
        assert!(p.expand("$", "abc", &groups).is_err());
    }

    #[test]
    fn splits_as_java() {
        fn split(re: &str, s: &str, limit: i64) -> Vec<String> {
            compile(re).unwrap().split(s, limit).unwrap().into_iter().map(String::from).collect()
        }
        assert_eq!(split(",", "a,b,,", 0), ["a", "b"]);
        assert_eq!(split(",", "a,b,,", -1), ["a", "b", "", ""]);
        assert_eq!(split(",", "a,b,c", 2), ["a", "b,c"]);
        assert_eq!(split("", "abc", 0), ["a", "b", "c"]);
        assert_eq!(split(",", "", 0), [""]);
        assert_eq!(split(",", "a", 0), ["a"]);
        assert!(split(",", ",,", 0).is_empty());
    }

    fn matcher(source: &str, input: &str) -> Matcher {
        Matcher {
            pattern: compile(source).unwrap(),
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
