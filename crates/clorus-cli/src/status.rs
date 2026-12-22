//! What a command is doing, written as Cargo writes it: a verb right-aligned
//! in 12 columns, then what it acts on. Status goes to stderr, so that what
//! a program prints on stdout is the program's alone (`clorus run | jq`
//! works). `-q` silences it; errors are always written.

use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};

static QUIET: AtomicBool = AtomicBool::new(false);

/// Silence status from now on (`-q`).
pub fn set_quiet(quiet: bool) {
    QUIET.store(quiet, Ordering::Relaxed);
}

fn quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}

/// `   Compiling app v0.1.0`.
pub fn status(verb: &str, message: impl Display) {
    if !quiet() {
        eprintln!("{verb:>12} {message}");
    }
}

/// A line of its own under a status: a hint, a next step.
pub fn note(message: impl Display) {
    if !quiet() {
        eprintln!("{message}");
    }
}
