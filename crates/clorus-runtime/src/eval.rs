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
#[no_mangle]
pub extern "C" fn clorus_eval(form: *mut Value) -> *mut Value {
    evaluate(Input::Form(form))
}

/// `(load-string s)`: every form of `s` (borrowed), compiled and run in
/// order; what the last evaluates to, nil when there is none.
#[no_mangle]
pub extern "C" fn clorus_load_string(source: *mut Value) -> *mut Value {
    if source.is_null() || unsafe { (*source).tag() } != ValueTag::String {
        return error::expected_but(source, "a string");
    }
    evaluate(Input::Source(unsafe { (*source).as_string() }))
}
