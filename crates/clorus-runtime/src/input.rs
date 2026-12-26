//! Readers, as Clojure's `*in*` and `clojure.java.io/reader` are: where
//! reading text comes from.
//!
//! A reader is text read ahead into a buffer, and where more comes from:
//! stdin, a file, or nothing (a string reader, as `with-in-str` binds, has
//! all its text in the buffer). `read-line` (`.readLine`), `.read` (a
//! character) and `read` (a form) all take from the buffer, pulling more a
//! line at a time, so they can be mixed on one reader as on Java's.

use crate::value::{Value, ValueTag};
use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex, MutexGuard};

pub struct Reader {
    state: Mutex<State>,
    /// Its class: what `*in*` is, or what `clojure.java.io/reader` returns.
    class: &'static str,
}

struct State {
    /// Text read from the source, not all taken yet.
    buffer: String,
    /// Where the text not taken yet starts in `buffer`.
    at: usize,
    source: Source,
}

enum Source {
    Stdin,
    File(BufReader<std::fs::File>),
    /// Another reader, read through: what `(BufferedReader. r)` and
    /// `(PushbackReader. r)` wrap, as Java's do.
    Wraps(Arc<Reader>),
    /// All the text there is is in the buffer.
    Done,
}

/// What reading a form from text gives: the form, and how many bytes of
/// the text it took; or that the text holds no form, or only the start of
/// one, so more text is needed; or an error.
pub(crate) enum Read<T> {
    Form(T, usize),
    Nothing,
    Incomplete(String),
    Error(T),
}

impl State {
    fn rest(&self) -> &str {
        &self.buffer[self.at..]
    }

    /// Takes `bytes` of the text.
    fn take(&mut self, bytes: usize) {
        self.at += bytes;
        // Drop what was taken once it is most of the buffer.
        if self.at > 4096 && self.at * 2 > self.buffer.len() {
            self.buffer.drain(..self.at);
            self.at = 0;
        }
    }

    /// Reads another line (with its terminator) from the source into the
    /// buffer; false at the end of the source.
    fn pull(&mut self) -> bool {
        let mut line = String::new();
        let read = match &mut self.source {
            Source::Stdin => std::io::stdin().lock().read_line(&mut line),
            Source::File(file) => file.read_line(&mut line),
            Source::Wraps(inner) => match inner.take_text() {
                Some(text) => {
                    self.buffer.push_str(&text);
                    return true;
                }
                None => Ok(0),
            },
            Source::Done => return false,
        };
        match read {
            Ok(n) if n > 0 => {
                self.buffer.push_str(&line);
                true
            }
            _ => {
                self.source = Source::Done;
                false
            }
        }
    }
}

impl Reader {
    fn new(source: Source, text: String, class: &'static str) -> Reader {
        Reader { state: Mutex::new(State { buffer: text, at: 0, source }), class }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next line, without its line terminator (`\n`, `\r\n` or `\r`);
    /// None at the end of the input.
    pub(crate) fn read_line(&self) -> Option<String> {
        let mut state = self.state();
        loop {
            let rest = state.rest();
            let (len, end) = (rest.len(), rest.find(['\n', '\r']));
            let (lone_cr, crlf) = end.map_or((false, false), |end| (rest[end..] == *"\r", rest[end..].starts_with("\r\n")));
            match end {
                // A `\r` last may be the start of `\r\n`.
                Some(_) if lone_cr && state.pull() => continue,
                Some(end) => {
                    let line = state.rest()[..end].to_string();
                    state.take(end + if crlf { 2 } else { 1 });
                    return Some(line);
                }
                None if state.pull() => continue,
                None if len == 0 => return None,
                None => {
                    let line = state.rest().to_string();
                    state.take(len);
                    return Some(line);
                }
            }
        }
    }

    /// The next character; None at the end of the input.
    pub(crate) fn read_char(&self) -> Option<char> {
        let mut state = self.state();
        loop {
            if let Some(c) = state.rest().chars().next() {
                state.take(c.len_utf8());
                return Some(c);
            }
            if !state.pull() {
                return None;
            }
        }
    }

    /// The next form, as `read` (given the text not taken yet) reads it,
    /// reading more of the source while it needs more; what it gives at
    /// the end of the input when there is no form, or an error made of
    /// `error`'s message for a form the input ends inside.
    pub(crate) fn read_form<T>(
        &self,
        mut read: impl FnMut(&str) -> Read<T>,
        at_end: impl FnOnce() -> T,
        error: impl FnOnce(&str) -> T,
    ) -> T {
        let mut state = self.state();
        loop {
            match read(state.rest()) {
                Read::Form(form, bytes) => {
                    state.take(bytes);
                    return form;
                }
                Read::Error(e) => return e,
                Read::Nothing if !state.pull() => {
                    let len = state.rest().len();
                    state.take(len);
                    return at_end();
                }
                Read::Incomplete(message) if !state.pull() => {
                    let len = state.rest().len();
                    state.take(len);
                    return error(&message);
                }
                Read::Nothing | Read::Incomplete(_) => {}
            }
        }
    }

    /// The rest of its text, all of it read: what `slurp` of a reader gives.
    pub(crate) fn read_rest(&self) -> String {
        let mut state = self.state();
        while state.pull() {}
        let rest = state.rest().to_string();
        let len = rest.len();
        state.take(len);
        rest
    }

    /// Text not taken yet: what is read ahead, else another line of the
    /// source; None at the end. What a reader wrapping this one pulls.
    fn take_text(&self) -> Option<String> {
        let mut state = self.state();
        if state.rest().is_empty() && !state.pull() {
            return None;
        }
        let text = state.rest().to_string();
        let len = text.len();
        state.take(len);
        Some(text)
    }

    /// Ends the reader: it reads nothing more, as a closed one. A reader
    /// wrapping another closes that one too, as Java's do.
    pub(crate) fn close(&self) {
        let mut state = self.state();
        if let Source::Wraps(inner) = &state.source {
            inner.close();
        }
        state.source = Source::Done;
        state.buffer.clear();
        state.at = 0;
    }

    /// Its class, as the class table names it.
    pub(crate) fn class_name(&self) -> &'static str {
        self.class
    }
}

fn reader_value(reader: Reader) -> *mut Value {
    Value::from_ptr(ValueTag::Reader, Arc::into_raw(Arc::new(reader)) as *mut u8)
}

/// Free a Reader value's reference to its reader.
pub(crate) unsafe fn release_reader_value(val: *mut Value) {
    drop(unsafe { Arc::from_raw((*val).as_ptr() as *const Reader) });
}

/// The reader a Reader value is, borrowed.
pub(crate) unsafe fn reader_of<'a>(val: *mut Value) -> Option<&'a Reader> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Reader).then(|| unsafe { &*((*val).as_ptr() as *const Reader) })
}

/// A reader of stdin, as `*in*` is.
#[no_mangle]
pub extern "C" fn clorus_stdin_reader() -> *mut Value {
    reader_value(Reader::new(Source::Stdin, String::new(), "LineNumberingPushbackReader"))
}

/// A reader of the string `s`, as `with-in-str` reads. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value (`s` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_string_reader(s: *mut Value) -> *mut Value {
    unsafe {
        if s.is_null() || crate::value::tag_of(s) != ValueTag::String {
            return crate::protocols::cast_error(s, "java.lang.String");
        }
        reader_value(Reader::new(Source::Done, (*s).as_string().to_string(), "LineNumberingPushbackReader"))
    }
}

/// `(StringReader. s)`: a reader of the string `s`. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value (`s` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_string_reader(s: *mut Value) -> *mut Value {
    unsafe {
        if s.is_null() || crate::value::tag_of(s) != ValueTag::String {
            return crate::protocols::cast_error(s, "java.lang.String");
        }
        reader_value(Reader::new(Source::Done, (*s).as_string().to_string(), "StringReader"))
    }
}

/// A reader of class `class` reading through the reader `r`, as Java's
/// `(BufferedReader. r)` and `(PushbackReader. r)` are. Borrows `r`.
fn wrapping(r: *mut Value, class: &'static str) -> *mut Value {
    unsafe {
        if reader_of(r).is_none() {
            return crate::protocols::cast_error(r, "java.io.Reader");
        }
        let raw = (*r).as_ptr() as *const Reader;
        Arc::increment_strong_count(raw);
        reader_value(Reader::new(Source::Wraps(Arc::from_raw(raw)), String::new(), class))
    }
}

/// `(BufferedReader. r)`. Borrows `r`.
///
/// # Safety
///
/// `r` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_buffered_reader(r: *mut Value) -> *mut Value {
    wrapping(r, "BufferedReader")
}

/// `(PushbackReader. r)`. Borrows `r`.
///
/// # Safety
///
/// `r` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_pushback_reader(r: *mut Value) -> *mut Value {
    wrapping(r, "PushbackReader")
}

/// The rest of the reader `r`'s text, as `slurp` reads it. Borrows `r`.
///
/// # Safety
///
/// `r` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_reader_rest(r: *mut Value) -> *mut Value {
    match unsafe { reader_of(r) } {
        Some(reader) => Value::string(&reader.read_rest()),
        None => crate::error::expected_but(r, "a reader"),
    }
}

/// A reader of the file at `path` (a string), as `clojure.java.io/reader`
/// opens one; a FileNotFoundException when it cannot be opened. Borrows
/// `path`.
///
/// # Safety
///
/// `path` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_file_reader(path: *mut Value) -> *mut Value {
    unsafe {
        let Some(path) = crate::host::string_arg(path) else {
            return crate::error::expected_but(path, "a file path");
        };
        match std::fs::File::open(path) {
            Ok(file) => reader_value(Reader::new(Source::File(BufReader::new(file)), String::new(), "BufferedReader")),
            Err(e) => crate::file::not_found(path, &e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Reader {
        Reader::new(Source::Done, s.to_string(), "LineNumberingPushbackReader")
    }

    #[test]
    fn reads_lines_as_java_does() {
        let reader = text("a\nb\r\nc\rd");
        let lines: Vec<String> = std::iter::from_fn(|| reader.read_line()).collect();
        assert_eq!(lines, ["a", "b", "c", "d"]);
        let reader = text("a\n");
        assert_eq!(reader.read_line().as_deref(), Some("a"));
        assert_eq!(reader.read_line(), None);
        let reader = text("λx");
        assert_eq!((reader.read_char(), reader.read_char(), reader.read_char()), (Some('λ'), Some('x'), None));
    }

    #[test]
    fn reads_a_file_a_line_at_a_time() {
        let dir = std::env::temp_dir().join(format!("clorus-input-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lines.txt");
        std::fs::write(&path, "one\r\ntwo\nthree").unwrap();
        let reader = Reader::new(
            Source::File(BufReader::new(std::fs::File::open(&path).unwrap())),
            String::new(),
            "BufferedReader",
        );
        assert_eq!(reader.read_char(), Some('o'));
        let lines: Vec<String> = std::iter::from_fn(|| reader.read_line()).collect();
        assert_eq!(lines, ["ne", "two", "three"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_forms_pulling_more_text_as_needed() {
        // A form "read" here is a run of `x`s: complete at a space or the
        // end of a line, incomplete while the text ends inside one.
        let read = |text: &str| {
            let start = text.len() - text.trim_start().len();
            let rest = &text[start..];
            if rest.is_empty() {
                return Read::Nothing;
            }
            match rest.find([' ', '\n']) {
                Some(end) => Read::Form(rest[..end].len(), start + end),
                None => Read::Incomplete("EOF while reading".into()),
            }
        };
        let reader = text("xx xxx\nx");
        let forms: Vec<usize> = (0..4).map(|_| reader.read_form(read, || 0, |_| 99)).collect();
        assert_eq!(forms, [2, 3, 99, 0]);
    }
}
