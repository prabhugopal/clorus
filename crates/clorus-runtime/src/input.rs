//! Readers, as Clojure's `*in*` is: where reading text comes from.
//!
//! `*in*` is a dynamic var in clojure.core holding a reader value: stdin,
//! or a string reader `with-in-str` binds. `read-line` reads a line of it
//! (`.readLine`, as Clojure's calls it on a LineNumberingPushbackReader),
//! and `.read` a character, as Java's readers do.

use crate::value::{Value, ValueTag};
use std::io::BufRead;
use std::sync::{Arc, Mutex};

pub enum Reader {
    Stdin,
    /// Text not read yet, from the byte offset `at`.
    Text(Mutex<(String, usize)>),
}

impl Reader {
    /// The next line, without its line terminator (`\n`, `\r\n` or `\r`);
    /// None at the end of the input.
    pub(crate) fn read_line(&self) -> Option<String> {
        match self {
            Reader::Stdin => {
                let mut line = String::new();
                match std::io::stdin().lock().read_line(&mut line) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => {
                        if line.ends_with('\n') {
                            line.pop();
                        }
                        if line.ends_with('\r') {
                            line.pop();
                        }
                        Some(line)
                    }
                }
            }
            Reader::Text(state) => {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                let (text, at) = &mut *state;
                if *at >= text.len() {
                    return None;
                }
                let rest = &text[*at..];
                let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
                let line = rest[..end].to_string();
                let terminator = if rest[end..].starts_with("\r\n") {
                    2
                } else {
                    usize::from(end < rest.len())
                };
                *at += end + terminator;
                Some(line)
            }
        }
    }

    /// The next character; None at the end of the input.
    pub(crate) fn read_char(&self) -> Option<char> {
        match self {
            Reader::Stdin => {
                let mut stdin = std::io::stdin().lock();
                let mut bytes = Vec::new();
                loop {
                    let buffer = stdin.fill_buf().ok()?;
                    let &byte = buffer.first()?;
                    stdin.consume(1);
                    bytes.push(byte);
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        return text.chars().next();
                    }
                    if bytes.len() >= 4 {
                        return Some(char::REPLACEMENT_CHARACTER);
                    }
                }
            }
            Reader::Text(state) => {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                let (text, at) = &mut *state;
                let c = text[*at..].chars().next()?;
                *at += c.len_utf8();
                Some(c)
            }
        }
    }

    /// The Java class Clojure's reader would be.
    pub(crate) fn class_name(&self) -> &'static str {
        "clojure.lang.LineNumberingPushbackReader"
    }
}

fn reader_value(reader: Reader) -> *mut Value {
    Value::from_ptr(ValueTag::Reader, Arc::into_raw(Arc::new(reader)) as *mut u8)
}

/// Free a Reader value's reference to its reader.
pub(crate) unsafe fn release_reader_value(val: *mut Value) {
    drop(Arc::from_raw((*val).as_ptr() as *const Reader));
}

/// The reader a Reader value is, borrowed.
pub(crate) unsafe fn reader_of<'a>(val: *mut Value) -> Option<&'a Reader> {
    (!val.is_null() && (*val).tag() == ValueTag::Reader).then(|| &*((*val).as_ptr() as *const Reader))
}

/// A reader of stdin.
#[no_mangle]
pub extern "C" fn clorus_stdin_reader() -> *mut Value {
    reader_value(Reader::Stdin)
}

/// A reader of the string `s`, as `with-in-str` reads. Borrows `s`.
#[no_mangle]
pub extern "C" fn clorus_string_reader(s: *mut Value) -> *mut Value {
    unsafe {
        if s.is_null() || (*s).tag() != ValueTag::String {
            return crate::protocols::cast_error(s, "java.lang.String");
        }
        reader_value(Reader::Text(Mutex::new(((*s).as_string().to_string(), 0))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lines_as_java_does() {
        let reader = Reader::Text(Mutex::new(("a\nb\r\nc\rd".to_string(), 0)));
        let lines: Vec<String> = std::iter::from_fn(|| reader.read_line()).collect();
        assert_eq!(lines, ["a", "b", "c", "d"]);
        let reader = Reader::Text(Mutex::new(("a\n".to_string(), 0)));
        assert_eq!(reader.read_line().as_deref(), Some("a"));
        assert_eq!(reader.read_line(), None);
        let reader = Reader::Text(Mutex::new(("λx".to_string(), 0)));
        assert_eq!((reader.read_char(), reader.read_char(), reader.read_char()), (Some('λ'), Some('x'), None));
    }
}
