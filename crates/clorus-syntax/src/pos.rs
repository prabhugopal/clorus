//! Where a form is in its source, for errors that point at it.

use serde::{Deserialize, Serialize};

/// The line and column (both from 1) a form starts at; `Pos::NONE` for a
/// form with no place in a source (one a macro or the compiler made).
///
/// A position is not part of a form's value, as Clojure's `:line` and
/// `:column` metadata are not: any two positions are equal, so forms (and
/// expressions) compare the same wherever they were read.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

impl Pos {
    pub const NONE: Pos = Pos { line: 0, column: 0 };

    pub fn new(line: usize, column: usize) -> Pos {
        Pos { line: line as u32, column: column as u32 }
    }

    pub fn is_known(self) -> bool {
        self.line > 0
    }

    /// `self`, or `outer` when `self` is not known.
    pub fn or(self, outer: Pos) -> Pos {
        if self.is_known() { self } else { outer }
    }
}

impl PartialEq for Pos {
    fn eq(&self, _: &Pos) -> bool {
        true
    }
}

impl From<crate::lexer::Span> for Pos {
    fn from(span: crate::lexer::Span) -> Pos {
        Pos::new(span.line, span.column)
    }
}

impl From<Pos> for crate::lexer::Span {
    fn from(pos: Pos) -> crate::lexer::Span {
        crate::lexer::Span::new(0, 0, pos.line as usize, pos.column as usize)
    }
}
