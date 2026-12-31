//! Loading Clorus programs, as Clojure loads them: each form is read, its
//! macros expanded by running them, then compiled and run in a JIT session
//! (`program`, `load`), with the compiled code cached between runs. The CLI
//! and the REPL use this crate; it re-exports the syntax and code generation
//! crates they need. See docs/ARCHITECTURE.md.

// Code as data, and macros that run as code
pub mod aot;
pub mod diagnostic;
pub use clorus_runtime::forms;
pub mod load;
pub mod macroexpand;
mod object_cache;
pub mod program;
pub mod status;
mod stdlib_cache;

pub mod toolchain;

// Re-export syntax
pub use clorus_syntax::{ast, lexer, parser, parse, parse_and_expand, Expr, Lexer, Parser, Token, RequireSpec, RustImport};

// Re-export codegen
pub use clorus_codegen::{codegen, CodeGen};
pub use clorus_codegen::codegen::{ClosureReturn, Returned, RustBridgeHook, RustCall, RustCallError, CALLABLE_KIND, COLLECTED_KIND, RETURNED_KIND, RETURNING_MARK};

// Re-export inkwell for convenience
pub use inkwell;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_end_to_end() {
        let exprs = parse("(+ 1 2)").unwrap();
        assert_eq!(exprs.len(), 1);
    }
}
