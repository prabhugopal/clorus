//! `StringBuilder`, as Java's: a mutable string that `append`, `insert`
//! and the rest change in place, returning the builder, so building text a
//! piece at a time costs as much as the text. Positions count characters,
//! as Clorus's strings do.


use std::sync::Mutex;

use crate::error::{self, Kind};
use crate::host::{host_value, int_arg, HostObject};
use crate::value::{Value, ValueTag};

pub struct StringBuilder(Mutex<Vec<char>>);

impl StringBuilder {
    fn chars(&self) -> std::sync::MutexGuard<'_, Vec<char>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// `(StringBuilder.)`, `(StringBuilder. capacity)` or `(StringBuilder.
/// text)`: a builder holding nothing, or `text`.
///
/// # Safety
///
/// `init` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_string_builder(init: *mut Value) -> *mut Value {
    let text = if init.is_null() || unsafe { crate::value::tag_of(init) } == ValueTag::Nil || unsafe { crate::value::tag_of(init) } == ValueTag::Long {
        Vec::new()
    } else {
        match unsafe { crate::string::str_of(init) } {
            Ok(s) => s.chars().collect(),
            Err(raised) => return raised,
        }
    };
    host_value(StringBuilder(Mutex::new(text)))
}

/// What `append` and `insert` add for `val`, as Java's `String.valueOf`:
/// `"null"` for nil, else its text.
unsafe fn text_of(val: *mut Value) -> Result<String, *mut Value> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil {
        Ok("null".to_string())
    } else {
        unsafe { crate::string::str_of(val) }
    }
}

/// `i` as a position in `0..=len` (`..len` when `inclusive` is false), or
/// the error Java's StringIndexOutOfBoundsException is.
fn index(i: i64, len: usize, inclusive: bool) -> Result<usize, *mut Value> {
    let limit = if inclusive { len as i64 } else { len as i64 - 1 };
    if (0..=limit).contains(&i) {
        Ok(i as usize)
    } else {
        Err(error::raise(Kind::Index, &format!("index {i} out of bounds for length {len}")))
    }
}

/// The value of `this`, returned by the methods that return the builder.
unsafe fn itself(this: *mut Value) -> *mut Value {
    unsafe { crate::value::clorus_retain(this) };
    this
}

impl HostObject for StringBuilder {
    fn class(&self) -> &'static str {
        "StringBuilder"
    }

    unsafe fn method(&self, this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        // An argument's text is read before the builder is locked: it may be
        // this builder, as in (.append sb sb).
        let added = match (name, args) {
            ("append", [x]) | ("insert", [_, x]) | ("replace", [_, _, x]) => match unsafe { text_of(*x) } {
                Ok(text) => Some(text),
                Err(raised) => return Some(raised),
            },
            _ => None,
        };
        let result = (|| -> Result<*mut Value, *mut Value> {
            let mut chars = self.chars();
            Ok(match (name, args) {
                ("append", [_]) => {
                    chars.extend(added.unwrap_or_default().chars());
                    unsafe { itself(this) }
                }
                ("insert", [at, _]) => {
                    let at = index(unsafe { int_arg(*at) }.ok_or_else(|| error::expected_but(*at, "an index"))?, chars.len(), true)?;
                    let text: Vec<char> = added.unwrap_or_default().chars().collect();
                    chars.splice(at..at, text);
                    unsafe { itself(this) }
                }
                ("toString", []) => Value::string(&chars.iter().collect::<String>()),
                ("length", []) => Value::long(chars.len() as i64),
                ("isEmpty", []) => Value::boolean(chars.is_empty()),
                ("charAt", [i]) => {
                    let i = index(unsafe { int_arg(*i) }.ok_or_else(|| error::expected_but(*i, "an index"))?, chars.len(), false)?;
                    Value::char(chars[i])
                }
                ("setCharAt", [i, c]) => {
                    let i = index(unsafe { int_arg(*i) }.ok_or_else(|| error::expected_but(*i, "an index"))?, chars.len(), false)?;
                    if unsafe { crate::value::tag_of(*c) } != ValueTag::Char {
                        return Err(error::expected_but(*c, "a character"));
                    }
                    chars[i] = unsafe { (**c).as_char() };
                    Value::nil()
                }
                ("deleteCharAt", [i]) => {
                    let i = index(unsafe { int_arg(*i) }.ok_or_else(|| error::expected_but(*i, "an index"))?, chars.len(), false)?;
                    chars.remove(i);
                    unsafe { itself(this) }
                }
                ("delete", [start, end]) => {
                    let len = chars.len();
                    let start = index(unsafe { int_arg(*start) }.ok_or_else(|| error::expected_but(*start, "an index"))?, len, true)?;
                    let end = unsafe { int_arg(*end) }.ok_or_else(|| error::expected_but(*end, "an index"))?;
                    if end < start as i64 {
                        return Err(error::raise(Kind::Index, &format!("start {start} is after end {end}")));
                    }
                    chars.drain(start..(end as usize).min(len));
                    unsafe { itself(this) }
                }
                ("replace", [start, end, _]) => {
                    let len = chars.len();
                    let start = index(unsafe { int_arg(*start) }.ok_or_else(|| error::expected_but(*start, "an index"))?, len, true)?;
                    let end = unsafe { int_arg(*end) }.ok_or_else(|| error::expected_but(*end, "an index"))?;
                    if end < start as i64 {
                        return Err(error::raise(Kind::Index, &format!("start {start} is after end {end}")));
                    }
                    let text: Vec<char> = added.unwrap_or_default().chars().collect();
                    chars.splice(start..(end as usize).min(len), text);
                    unsafe { itself(this) }
                }
                ("reverse", []) => {
                    chars.reverse();
                    unsafe { itself(this) }
                }
                ("setLength", [n]) => {
                    let n = unsafe { int_arg(*n) }.ok_or_else(|| error::expected_but(*n, "a length"))?;
                    if n < 0 {
                        return Err(error::raise(Kind::Index, &format!("length {n} is negative")));
                    }
                    chars.resize(n as usize, '\0');
                    Value::nil()
                }
                ("substring", [start]) => {
                    let start = index(unsafe { int_arg(*start) }.ok_or_else(|| error::expected_but(*start, "an index"))?, chars.len(), true)?;
                    Value::string(&chars[start..].iter().collect::<String>())
                }
                ("substring", [start, end]) => {
                    let len = chars.len();
                    let start = index(unsafe { int_arg(*start) }.ok_or_else(|| error::expected_but(*start, "an index"))?, len, true)?;
                    let end = index(unsafe { int_arg(*end) }.ok_or_else(|| error::expected_but(*end, "an index"))?, len, true)?;
                    if end < start {
                        return Err(error::raise(Kind::Index, &format!("start {start} is after end {end}")));
                    }
                    Value::string(&chars[start..end].iter().collect::<String>())
                }
                ("indexOf" | "lastIndexOf", [s]) => {
                    let Some(needle) = (unsafe { crate::host::string_arg(*s) }) else {
                        return Err(error::expected_but(*s, "a string"));
                    };
                    let text: String = chars.iter().collect();
                    let found = if name == "indexOf" { text.find(needle) } else { text.rfind(needle) };
                    Value::long(found.map_or(-1, |byte| text[..byte].chars().count() as i64))
                }
                _ => return Err(std::ptr::null_mut()),
            })
        })();
        match result {
            Ok(value) => Some(value),
            Err(raised) if raised.is_null() => None,
            Err(raised) => Some(raised),
        }
    }

    fn text(&self) -> Option<String> {
        Some(self.chars().iter().collect())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
