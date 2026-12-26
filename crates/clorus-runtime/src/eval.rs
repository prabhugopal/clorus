//! `eval` and `load-string`: compiling and running code while the program
//! runs, as Clojure's `eval` does.
//!
//! The compiler is not part of the runtime. A program run by `clorus run`
//! or in the REPL has it, and installs it here as the evaluator when it
//! starts; a program built ahead of time does not, and `eval` there is an
//! error that says so, rather than every binary carrying LLVM.

use std::sync::OnceLock;

use crate::error::{self, Kind};
use crate::value::{Value, ValueTag};

/// What to evaluate: a form, as data, or source text, every form of it.
pub enum Input<'a> {
    Form(*mut Value),
    Source(&'a str),
    /// `load-file`: the file at this path, as given.
    File(&'a str),
    /// `load`: the lib at this path in the source paths (`clojure/set`),
    /// without its extension.
    Lib(&'a str),
}

/// Compiles and runs `Input` in the namespace `*ns*` names. Returns what
/// it evaluates to, owned, or the exception it raised: the code's own, or
/// a `:compile` error when it does not compile.
pub type Evaluator = fn(Input) -> *mut Value;

static EVALUATOR: OnceLock<Evaluator> = OnceLock::new();

/// Make `evaluator` the one `eval` uses. The first one installed stays.
pub fn install(evaluator: Evaluator) {
    let _ = EVALUATOR.set(evaluator);
}

fn evaluate(input: Input) -> *mut Value {
    match EVALUATOR.get() {
        Some(evaluator) => evaluator(input),
        None => error::raise(
            Kind::Unsupported,
            "eval needs the compiler, which a program built ahead of time does not include: run it with `clorus run`",
        ),
    }
}

/// `(eval form)`: `form` (borrowed), compiled and run.
///
/// # Safety
///
/// `form` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_eval(form: *mut Value) -> *mut Value {
    evaluate(Input::Form(form))
}

/// `(load-string s)`: every form of `s` (borrowed), compiled and run in
/// order; what the last evaluates to, nil when there is none.
///
/// # Safety
///
/// `source` is a live value (`source` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_load_string(source: *mut Value) -> *mut Value {
    if source.is_null() || unsafe { crate::value::tag_of(source) } != ValueTag::String {
        return error::expected_but(source, "a string");
    }
    evaluate(Input::Source(unsafe { (*source).as_string() }))
}

/// `(load-file path)`: every form of the file at `path` (a string,
/// borrowed), compiled and run in order, as loading a file does; what the
/// last evaluates to.
///
/// # Safety
///
/// `path` is a live value (`path` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_load_file(path: *mut Value) -> *mut Value {
    if path.is_null() || unsafe { crate::value::tag_of(path) } != ValueTag::String {
        return error::expected_but(path, "a string");
    }
    evaluate(Input::File(unsafe { (*path).as_string() }))
}

/// `(load path)`, for one path: the lib at `path` (a string, borrowed,
/// relative to the source paths and without its extension) loaded again.
///
/// # Safety
///
/// `path` is a live value (`path` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_load_lib(path: *mut Value) -> *mut Value {
    if path.is_null() || unsafe { crate::value::tag_of(path) } != ValueTag::String {
        return error::expected_but(path, "a string");
    }
    evaluate(Input::Lib(unsafe { (*path).as_string() }))
}
