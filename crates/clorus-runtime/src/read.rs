//! `read-string` and `clojure.edn/read-string`: text to data, with the
//! reader the compiler reads code with (`clorus_syntax::reader`), so code
//! and data read alike everywhere, a program built ahead of time included.
//!
//! `read-string` reads Clojure code as data in the namespace `*ns*` names
//! (`::k`, `alias/x`, syntax-quote), with `#?` only when its options allow
//! it and no `:line` metadata, as Clojure's does; `clojure.edn` reads edn,
//! which has no reader macros for code. A tagged literal is read by the
//! function its options give for the tag, else their `:default`, else it
//! is an error.

use clorus_syntax::lexer::Lexer;
use clorus_syntax::reader::{ReadCond, ReadOptions, Reader, DUPLICATE_KEY};

use crate::error::{self, Kind};
use crate::input::Read;
use crate::forms::Values;
use crate::value::{clorus_release, Value, ValueTag};

/// `(read-string opts s)`: the first form of `s`, as data. `opts` is a map
/// (borrowed): `:eof` (what reading no form gives, else an error),
/// `:read-cond :allow` and `:features`, and `:readers` and `:default` for
/// tagged literals (`read-string` in core passes `*data-readers*` and
/// `*default-data-reader-fn*` as these). Returns an owned value.
///
/// # Safety
///
/// `opts` and `source` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_string(opts: *mut Value, source: *mut Value) -> *mut Value {
    read(Mode::Code, opts, source)
}

/// `(clojure.edn/read-string opts s)`: the first form of `s`, read as edn;
/// nil for nil or for text with no form (unless `:eof` says otherwise).
///
/// # Safety
///
/// `opts` and `source` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_edn(opts: *mut Value, source: *mut Value) -> *mut Value {
    read(Mode::Edn, opts, source)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Code,
    Edn,
}

fn read(mode: Mode, opts: *mut Value, source: *mut Value) -> *mut Value {
    if !is_nil(opts) && tag(opts) != ValueTag::HashMap {
        return error::expected_but(opts, "a map of options");
    }
    let text = match tag(source) {
        ValueTag::String => unsafe { (*source).as_string() },
        ValueTag::Nil if mode == Mode::Edn => return Value::nil(),
        _ => return error::expected_but(source, "a string"),
    };
    let options = match reader_options(mode, opts) {
        Ok(options) => options,
        Err(error) => return error,
    };
    match read_first(&options, opts, text, false) {
        Read::Form(value, _) | Read::Error(value) => value,
        Read::Nothing => at_end(mode == Mode::Edn, opts, false),
        Read::Incomplete(message) => read_error(&message),
    }
}

/// `(read opts stream)`: the next form `stream` (a reader) has, as data,
/// read as `read-string` reads; with `with_text` true, `[form text]`, the
/// form and the text it was read from, as `read+string` gives. Reads more
/// of the stream while a form is unfinished. Borrows its arguments.
///
/// # Safety
///
/// `opts`, `stream` and `with_text` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_from(opts: *mut Value, stream: *mut Value, with_text: *mut Value) -> *mut Value {
    read_stream(Mode::Code, opts, stream, unsafe { crate::value::clorus_is_truthy(with_text) } != 0)
}

/// `(clojure.edn/read opts stream)`: the next form of the reader `stream`,
/// read as edn. At its end: the `:eof` option's value, else an error.
///
/// # Safety
///
/// `opts` and `stream` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_edn_from(opts: *mut Value, stream: *mut Value) -> *mut Value {
    read_stream(Mode::Edn, opts, stream, false)
}

fn read_stream(mode: Mode, opts: *mut Value, stream: *mut Value, with_text: bool) -> *mut Value {
    let Some(reader) = (unsafe { crate::input::reader_of(stream) }) else {
        return error::expected_but(stream, "a reader");
    };
    if !is_nil(opts) && tag(opts) != ValueTag::HashMap {
        return error::expected_but(opts, "a map of options");
    }
    let options = match reader_options(mode, opts) {
        Ok(options) => options,
        Err(error) => return error,
    };
    reader.read_form(
        |text| read_first(&options, opts, text, with_text),
        || at_end(false, opts, with_text),
        read_error,
    )
}

/// The first form of `text`, as data, and how many bytes of `text` it
/// takes; or that `text` has no form, or ends inside one (more text may
/// finish it); or the error in it. With `with_text`, the form is
/// `[form text]`, its text without the space around it.
fn read_first(options: &ReadOptions, opts: *mut Value, text: &str, with_text: bool) -> Read<*mut Value> {
    let (tokens, lex_error) = Lexer::new(text).tokenize_prefix();
    let resolver = crate::namespace::ReadingIn(crate::namespace::current());
    let mut reader = Reader::with_options(tokens, &resolver, options.clone());
    let unterminated = |e: &String| e.starts_with(clorus_syntax::lexer::UNTERMINATED);
    match reader.read_top() {
        Ok(Some(form)) => {
            let end = byte_offset(text, reader.form_end());
            let readers = option(opts, "readers");
            let default = option(opts, "default");
            let value = Values { positions: false, tagged: &mut |tag, value| tagged(tag, value, readers, default) }
                .of(&form);
            crate::value::release_all([readers, default].into_iter().flatten());
            let value = if with_text { pair(value, Value::string(text[..end].trim())) } else { value };
            Read::Form(value, end)
        }
        Ok(None) => match lex_error {
            Some(e) if unterminated(&e) => Read::Incomplete(e),
            Some(e) => Read::Error(read_error(&e)),
            None => Read::Nothing,
        },
        Err(e) if e.starts_with(clorus_syntax::reader::EOF_WHILE_READING) => match lex_error {
            Some(lexed) if !unterminated(&lexed) => Read::Error(read_error(&lexed)),
            Some(lexed) => Read::Incomplete(lexed),
            None => Read::Incomplete(e),
        },
        Err(e) => Read::Error(read_error(&e)),
    }
}

/// What reading gives at the end of the input: the `:eof` option's value,
/// else nil for edn, else an error; with `with_text`, `[that ""]`.
fn at_end(nil_at_end: bool, opts: *mut Value, with_text: bool) -> *mut Value {
    let value = match option(opts, "eof") {
        Some(eof) if !is_keyword(eof, "eofthrow") => eof,
        other => {
            crate::value::release_all(other);
            if !nil_at_end {
                return read_error(clorus_syntax::reader::EOF_WHILE_READING);
            }
            Value::nil()
        }
    };
    if with_text {
        pair(value, Value::string(""))
    } else {
        value
    }
}

/// `[a b]`, taking both.
fn pair(a: *mut Value, b: *mut Value) -> *mut Value {
    let empty = crate::vector::clorus_vector_empty();
    let one = unsafe { crate::vector::clorus_vector_conj(empty, a) };
    let two = unsafe { crate::vector::clorus_vector_conj(one, b) };
    crate::value::release_all([empty, one, a, b]);
    two
}

/// The byte offset of the `chars`th character of `text`.
fn byte_offset(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

/// How `opts` asks to read: what `#?` does and the features it selects
/// (`:clorus` always, as `:clj` is always Clojure's), or the error for an
/// option Clorus does not have.
fn reader_options(mode: Mode, opts: *mut Value) -> Result<ReadOptions, *mut Value> {
    if mode == Mode::Edn {
        return Ok(ReadOptions::edn());
    }
    let mut options = ReadOptions::data();
    options.read_cond = match option(opts, "read-cond") {
        Some(how) if is_keyword(how, "allow") => {
            unsafe { clorus_release(how) };
            ReadCond::Allow
        }
        Some(how) if is_keyword(how, "preserve") => {
            unsafe { clorus_release(how) };
            return Err(error::raise(
                Kind::Unsupported,
                "read-string: {:read-cond :preserve} is not supported: Clorus has no reader-conditional values",
            ));
        }
        other => {
            crate::value::release_all(other);
            ReadCond::Disallow
        }
    };
    if let Some(features) = option(opts, "features") {
        let mut seq = unsafe { crate::collections::clorus_seq(features) };
        while !is_nil(seq) {
            let feature = unsafe { crate::collections::clorus_first(seq) };
            if tag(feature) == ValueTag::Keyword {
                options.features.push(unsafe { (*feature).as_keyword() }.to_string());
            }
            unsafe { clorus_release(feature) };
            let rest = unsafe { crate::collections::clorus_rest(seq) };
            unsafe { clorus_release(seq) };
            seq = unsafe { crate::collections::clorus_seq(rest) };
            unsafe { clorus_release(rest) };
        }
        unsafe { clorus_release(seq) };
        unsafe { clorus_release(features) };
    }
    Ok(options)
}

/// The value of the tagged literal `#tag value` (`value` owned), as
/// Clojure's reader finds it: the reader function `readers` maps the tag's
/// symbol to, else the default data reader for the tag (`#uuid`, `#inst`),
/// else `default` called with the symbol and the value, else an error.
fn tagged(tag: &str, value: *mut Value, readers: Option<*mut Value>, default: Option<*mut Value>) -> *mut Value {
    let symbol = Value::symbol(tag);
    let reader = readers.map(|readers| unsafe { crate::map::clorus_map_get(readers, symbol) }).filter(|f| !is_nil(*f));
    let result = match (reader, default.filter(|f| !is_nil(*f))) {
        (Some(reader), _) => {
            let result = call(reader, &[value]);
            unsafe { clorus_release(reader) };
            result
        }
        (None, default) => match (crate::instant::default_reader(tag, value), default) {
            (Some(read), _) => read,
            (None, Some(default)) => call(default, &[symbol, value]),
            (None, None) => error::raise(Kind::Read, &format!("No reader function for tag {tag}")),
        },
    };
    unsafe { clorus_release(symbol) };
    unsafe { clorus_release(value) };
    result
}

/// `f` called with `args` (borrowed); its value, owned.
fn call(f: *mut Value, args: &[*mut Value]) -> *mut Value {
    unsafe { crate::function::clorus_function_call(f, args.as_ptr(), args.len() as i32) }
}

/// The reader's error `message`: a duplicate key is an illegal argument,
/// as in Clojure; anything else is a read error.
fn read_error(message: &str) -> *mut Value {
    let kind = if message.starts_with(DUPLICATE_KEY) { Kind::IllegalArgument } else { Kind::Read };
    error::raise(kind, message)
}

/// The value `opts` has for the keyword `key`, owned; None when `opts` has
/// no such key (an option given as nil is Some(nil)).
fn option(opts: *mut Value, key: &str) -> Option<*mut Value> {
    if is_nil(opts) {
        return None;
    }
    let key = Value::keyword(key);
    let present = unsafe { crate::collections::clorus_contains(opts, key) };
    let value = (unsafe { crate::value::clorus_is_truthy(present) } != 0).then(|| unsafe { crate::map::clorus_map_get(opts, key) });
    unsafe { clorus_release(present) };
    unsafe { clorus_release(key) };
    value
}

fn is_keyword(value: *mut Value, name: &str) -> bool {
    tag(value) == ValueTag::Keyword && unsafe { (*value).as_keyword() } == name
}

fn tag(value: *mut Value) -> ValueTag {
    if value.is_null() {
        ValueTag::Nil
    } else {
        unsafe { crate::value::tag_of(value) }
    }
}

fn is_nil(value: *mut Value) -> bool {
    tag(value) == ValueTag::Nil
}
