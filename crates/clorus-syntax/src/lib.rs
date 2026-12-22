//! Clorus Syntax - Lexer, Parser, and AST
//!
//! This crate provides the frontend for the Clorus language:
//! - Lexical analysis (tokenization)
//! - Syntax parsing (S-expressions)
//! - Abstract Syntax Tree representation
//!
//! This crate has no external dependencies and can be used standalone
//! for syntax highlighting, linting, or other tooling.

pub mod ast;
pub mod classes;
pub mod data_readers;
pub mod lexer;
pub mod parser;
pub mod pos;
pub mod destructure;
pub mod protocols;
pub mod reader;
pub mod source;

// Re-export main types
pub use ast::{Expr, RequireSpec, RustImport, Pattern};
pub use lexer::{Lexer, Token};
pub use parser::{parse_str, Parser};

/// Convenience function to parse source code
pub fn parse(source: &str) -> Result<Vec<Expr>, String> {
    parse_str(source)
}

/// Parse source code and lower destructuring, as the code generator takes
/// forms. Macros are expanded on forms (read data) before parsing, where a
/// program is loaded.
pub fn parse_and_expand(source: &str) -> Result<Vec<Expr>, String> {
    Ok(parse_str(source)?.into_iter().map(destructure::lower).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_integration() {
        let exprs = parse("(+ 1 2)").unwrap();
        assert_eq!(exprs.len(), 1);
    }
}
