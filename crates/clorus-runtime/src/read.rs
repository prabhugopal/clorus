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
use crate::forms::Values;
use crate::value::{clorus_release, Value, ValueTag};

/// `(read-string opts s)`: the first form of `s`, as data. `opts` is a map
/// (borrowed): `:eof` (what reading no form gives, else an error),
/// `:read-cond :allow` and `:features`, and `:readers` and `:default` for
/// tagged literals (`read-string` in core passes `*data-readers*` and
/// `*default-data-reader-fn*` as these). Returns an owned value.
#[no_mangle]
pub extern "C" fn clorus_read_string(opts: *mut Value, source: *mut Value) -> *mut Value {
    read(Mode::Code, opts, source)
}

/// `(clojure.edn/read-string opts s)`: the first form of `s`, read as edn;
/// nil for nil or for text with no form (unless `:eof` says otherwise).
#[no_mangle]
pub extern "C" fn clorus_read_edn(opts: *mut Value, source: *mut Value) -> *mut Value {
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
    let tokens = match Lexer::new(text).tokenize() {
        Ok(tokens) => tokens,
        Err(e) => return read_error(&e),
    };
    let resolver = crate::namespace::ReadingIn(crate::namespace::current());
    let mut reader = Reader::with_options(tokens, &resolver, options);
    match reader.read_top() {
        Ok(Some(form)) => {
            let readers = option(opts, "readers");
            let default = option(opts, "default");
            let value = Values { positions: false, tagged: &mut |tag, value| tagged(tag, value, readers, default) }
                .of(&form);
            [readers, default].into_iter().flatten().for_each(|v| clorus_release(v));
            value
        }
        Ok(None) => match option(opts, "eof") {
            Some(eof) if !is_keyword(eof, "eofthrow") => eof,
            other => {
                other.into_iter().for_each(|v| clorus_release(v));
                match mode {
                    Mode::Edn => Value::nil(),
                    Mode::Code => read_error(clorus_syntax::reader::EOF_WHILE_READING),
                }
            }
        },
        Err(e) => read_error(&e),
    }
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
            clorus_release(how);
            ReadCond::Allow
        }
        Some(how) if is_keyword(how, "preserve") => {
            clorus_release(how);
            return Err(error::raise(
                Kind::Unsupported,
                "read-string: {:read-cond :preserve} is not supported: Clorus has no reader-conditional values",
            ));
        }
        other => {
            other.into_iter().for_each(|v| clorus_release(v));
            ReadCond::Disallow
        }
    };
    if let Some(features) = option(opts, "features") {
        let mut seq = crate::collections::clorus_seq(features);
        while !is_nil(seq) {
            let feature = crate::collections::clorus_first(seq);
            if tag(feature) == ValueTag::Keyword {
                options.features.push(unsafe { (*feature).as_keyword() }.to_string());
            }
            clorus_release(feature);
            let rest = crate::collections::clorus_rest(seq);
            clorus_release(seq);
            seq = crate::collections::clorus_seq(rest);
            clorus_release(rest);
        }
        clorus_release(seq);
        clorus_release(features);
    }
    Ok(options)
}

/// The value of the tagged literal `#tag value` (`value` owned), as
/// Clojure's reader finds it: the reader function `readers` maps the tag's
/// symbol to, else the default data reader for the tag (`#uuid`, `#inst`),
/// else `default` called with the symbol and the value, else an error.
fn tagged(tag: &str, value: *mut Value, readers: Option<*mut Value>, default: Option<*mut Value>) -> *mut Value {
    let symbol = Value::symbol(tag);
    let reader = readers.map(|readers| crate::map::clorus_map_get(readers, symbol)).filter(|f| !is_nil(*f));
    let result = match (reader, default.filter(|f| !is_nil(*f))) {
        (Some(reader), _) => {
            let result = call(reader, &[value]);
            clorus_release(reader);
            result
        }
        (None, default) => match (crate::instant::default_reader(tag, value), default) {
            (Some(read), _) => read,
            (None, Some(default)) => call(default, &[symbol, value]),
            (None, None) => error::raise(Kind::Read, &format!("No reader function for tag {tag}")),
        },
    };
    clorus_release(symbol);
    clorus_release(value);
    result
}

/// `f` called with `args` (borrowed); its value, owned.
fn call(f: *mut Value, args: &[*mut Value]) -> *mut Value {
    crate::function::clorus_function_call(f, args.as_ptr(), args.len() as i32)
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
    let present = crate::collections::clorus_contains(opts, key);
    let value = (crate::value::clorus_is_truthy(present) != 0).then(|| crate::map::clorus_map_get(opts, key));
    clorus_release(present);
    clorus_release(key);
    value
}

fn is_keyword(value: *mut Value, name: &str) -> bool {
    tag(value) == ValueTag::Keyword && unsafe { (*value).as_keyword() } == name
}

fn tag(value: *mut Value) -> ValueTag {
    if value.is_null() {
        ValueTag::Nil
    } else {
        unsafe { (*value).tag() }
    }
}

fn is_nil(value: *mut Value) -> bool {
    tag(value) == ValueTag::Nil
}
