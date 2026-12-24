//! Errors as Clorus shows them (see docs/design/ERRORS.md): what went wrong,
//! where, the source there with the place marked, and how to fix it.
//!
//! ```text
//! error: Unable to resolve symbol: hh in this context
//!  --> src/area.clrs:3:8
//!   |
//! 2 | (defn area [w h]
//! 3 |   (* w hh))
//!   |        ^^ not found in this scope
//!   |
//!   = help: a local with a similar name exists: `h`
//! ```

use clorus_syntax::lexer::{Lexer, Token};
use clorus_syntax::pos::Pos;

pub use clorus_runtime::diagnostic::{Diagnostic, Mark};

/// An error placed in the source: its message, where it is, in which of
/// Clojure's phases, and how it is shown (`report`).
#[derive(Debug, Clone)]
pub struct Located {
    pub message: String,
    pub file: String,
    /// Where, as Clojure's error data says: the form a compile error is in
    /// (the report marks the symbol in it), where reading stopped.
    pub line: usize,
    pub column: usize,
    /// `read-source` or `compile-syntax-check`.
    pub phase: &'static str,
    pub report: String,
}

impl Located {
    fn of(diagnostic: Diagnostic, source: Option<&str>, at: Pos, phase: &'static str) -> Located {
        Located {
            report: diagnostic.render(source),
            line: at.line as usize,
            column: at.column as usize,
            phase,
            message: diagnostic.message,
            file: diagnostic.file,
        }
    }

    /// The error raised as an exception, for code that compiles code as
    /// it runs (`load`, `eval`): it says the message, and is shown, when
    /// nothing catches it, as `report`.
    pub fn raise(&self) -> *mut clorus_runtime::value::Value {
        clorus_runtime::error::raise_compile(&self.message, self.phase, &self.file, self.line, self.column, &self.report)
    }
}

/// An error compiling the top-level form at `form_at` (`path:line:column`)
/// in `source` (read from the path when not given): placed at the
/// innermost call with a position around what raised it, and at what in
/// that call it is about (`place`), when the compiler knows them.
pub fn compiling(
    form_at: &str,
    source: Option<&str>,
    message: &str,
    place: Option<clorus_codegen::ErrorPlace>,
    help: Vec<String>,
) -> Located {
    let (file, form) = split_location(form_at);
    let read = source.map(str::to_string).or_else(|| std::fs::read_to_string(&file).ok());
    let pos = place.as_ref().map_or(form, |p| p.pos.or(form));
    let subject = place.as_ref().and_then(|p| p.subject.as_ref());
    let symbol = subject.map(|s| s.symbol.as_str());
    let mut at = read.as_deref().map_or(
        Mark { line: pos.line as usize, column: pos.column as usize, width: 1, label: None },
        |source| mark(source, pos, symbol),
    );
    at.label = subject.and_then(|s| s.label.clone());
    let diagnostic = Diagnostic { message: message.to_string(), file, mark: at, form_line: form.line as usize, notes: Vec::new(), help };
    Located::of(diagnostic, read.as_deref(), pos, "compile-syntax-check")
}

/// An error reading source at `at` (`path:line:column`) in `source` (read
/// from the path when not given), in a form that starts at `form`
/// (`(line, column)`, `(0, 0)` for none; context is shown from there). A
/// form the input ends inside is marked where it opens, and the message
/// says the line, as Clojure's does; the error's data keeps where the input
/// ended, as Clojure's.
pub fn reading(at: &str, source: Option<&str>, message: &str, form: (usize, usize)) -> Located {
    let (file, pos) = split_location(at);
    let read = source.map(str::to_string).or_else(|| std::fs::read_to_string(&file).ok());
    let (form_line, form_column) = if form.0 == 0 { (pos.line as usize, pos.column as usize) } else { form };
    let at_form = (form_line, form_column) == (pos.line as usize, pos.column as usize);
    let unclosed = message.starts_with(clorus_syntax::reader::EOF_WHILE_READING) && !at_form;
    let (mark, message) = if unclosed {
        let opens = Mark { line: form_line, column: form_column, width: 1, label: Some("this form is never closed".to_string()) };
        (opens, format!("{message}, starting at line {form_line}"))
    } else {
        (Mark { line: pos.line as usize, column: pos.column as usize, width: 1, label: None }, message.to_string())
    };
    let diagnostic = Diagnostic { message, file, mark, form_line, notes: Vec::new(), help: Vec::new() };
    Located::of(diagnostic, read.as_deref(), pos, "read-source")
}

/// An error as it is shown: a diagnostic as it is, any other message
/// under the same `error:` header.
pub fn shown(message: &str) -> String {
    if message.starts_with("error") {
        message.to_string()
    } else {
        format!("error: {message}")
    }
}

/// The file of a location `path:line:column`.
pub fn file_of(location: &str) -> &str {
    let mut parts = location.rsplitn(3, ':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(_), Some(path)) => path,
        _ => location,
    }
}

/// Where `path:line:column` is in its file.
pub fn position_of(location: &str) -> Pos {
    split_location(location).1
}

/// `path:line:column` as the path and the position.
fn split_location(location: &str) -> (String, Pos) {
    let mut parts = location.rsplitn(3, ':');
    let column = parts.next().and_then(|c| c.parse().ok());
    let line = parts.next().and_then(|l| l.parse().ok());
    match (parts.next(), line, column) {
        (Some(path), Some(line), Some(column)) => (path.to_string(), Pos::new(line, column)),
        _ => (location.to_string(), Pos::NONE),
    }
}

/// The mark for an error at the call that starts at `call` in `source`:
/// the symbol `subject` inside the call when there is one, else the call
/// (to the end of its line when it spans more than one).
pub fn mark(source: &str, call: Pos, subject: Option<&str>) -> Mark {
    let fallback = Mark { line: call.line as usize, column: call.column as usize, width: 1, label: None };
    let Ok(tokens) = Lexer::new(source).tokenize() else { return fallback };
    let Some(start) =
        tokens.iter().position(|t| t.span().line == call.line as usize && t.span().column == call.column as usize)
    else {
        return fallback;
    };
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(start) {
        match token {
            Token::LParen(_) | Token::LBracket(_) | Token::LBrace(_) | Token::HashSetStart(_)
            | Token::ShorthandFnStart(_) => depth += 1,
            Token::RParen(_) | Token::RBracket(_) | Token::RBrace(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if subject.is_some() {
                        break;
                    }
                    let (open, close) = (tokens[start].span(), token.span());
                    let width = if close.line == open.line {
                        close.column + 1 - open.column
                    } else {
                        source.lines().nth(open.line - 1).map_or(1, |l| l.chars().count() + 1 - open.column)
                    };
                    return Mark { width, ..fallback };
                }
            }
            Token::Symbol(name, span) if Some(name.as_str()) == subject => {
                return Mark { line: span.line, column: span.column, width: name.chars().count(), label: None };
            }
            Token::Eof(_) => break,
            _ => {}
        }
        if depth == 0 && i > start {
            break;
        }
    }
    fallback
}

pub use clorus_runtime::diagnostic::similar;


#[cfg(test)]
mod tests {
    use super::*;

    const AREA: &str = "(ns user)\n(defn area [w h]\n  (* w hh))\n";

    #[test]
    fn marks_the_symbol_inside_the_call() {
        assert_eq!(mark(AREA, Pos::new(3, 3), Some("hh")), Mark { line: 3, column: 8, width: 2, label: None });
    }

    #[test]
    fn marks_a_one_line_call_whole() {
        assert_eq!(mark(AREA, Pos::new(3, 3), None), Mark { line: 3, column: 3, width: 8, label: None });
    }

    #[test]
    fn marks_a_call_over_lines_to_the_end_of_its_first() {
        assert_eq!(mark(AREA, Pos::new(2, 1), None), Mark { line: 2, column: 1, width: 16, label: None });
    }

    fn about(symbol: &str, label: &str) -> clorus_codegen::ErrorPlace {
        clorus_codegen::ErrorPlace {
            file: None,
            pos: Pos::new(3, 3),
            subject: Some(clorus_codegen::ErrorSubject {
                symbol: symbol.to_string(),
                label: Some(label.to_string()),
                unresolved_among: None,
                help: None,
            }),
        }
    }

    #[test]
    fn a_compile_error_is_placed_at_the_symbol_it_is_about() {
        let located = compiling(
            "src/area.clrs:2:1",
            Some(AREA),
            "Unable to resolve symbol: hh in this context",
            Some(about("hh", "not found in this scope")),
            vec!["a local with a similar name exists: `h`".to_string()],
        );
        // The data's place is the call; the report marks the symbol in it.
        assert_eq!((located.file.as_str(), located.line, located.column), ("src/area.clrs", 3, 3));
        assert_eq!(located.phase, "compile-syntax-check");
        assert_eq!(located.message, "Unable to resolve symbol: hh in this context");
        let report = &located.report;
        assert!(report.starts_with("error: Unable to resolve symbol: hh in this context\n"), "{report}");
        assert!(report.contains("--> src/area.clrs:3:8"), "{report}");
        assert!(report.contains("^^ not found in this scope"), "{report}");
        assert!(report.contains("help: a local with a similar name exists: `h`"), "{report}");
    }

    #[test]
    fn a_compile_error_without_a_place_is_at_its_form() {
        let located = compiling("src/area.clrs:2:1", Some(AREA), "boom", None, Vec::new());
        assert_eq!((located.line, located.column), (2, 1));
        assert!(located.report.contains("--> src/area.clrs:2:1"), "{}", located.report);
    }

    #[test]
    fn a_read_error_is_at_its_position_with_its_form_shown() {
        let located = reading("src/area.clrs:3:9", Some(AREA), "Unmatched delimiter: )", (2, 1));
        assert_eq!((located.line, located.column, located.phase), (3, 9, "read-source"));
        assert!(located.report.contains("(defn area [w h]"), "{}", located.report);
    }

    #[test]
    fn a_form_never_closed_is_marked_where_it_opens() {
        let unclosed = "(ns user)\n(defn area [w h]\n  (* w h)\n";
        let located = reading("src/area.clrs:4:1", Some(unclosed), "EOF while reading a list", (2, 1));
        // Its data is where the input ends, as Clojure's.
        assert_eq!((located.line, located.column), (4, 1));
        assert_eq!(located.message, "EOF while reading a list, starting at line 2");
        assert!(located.report.contains("--> src/area.clrs:2:1"), "{}", located.report);
        assert!(located.report.contains("^ this form is never closed"), "{}", located.report);
    }

    #[test]
    fn locations_split_into_file_and_position() {
        assert_eq!(file_of("src/a/b.clrs:3:4"), "src/a/b.clrs");
        assert_eq!(file_of("REPL"), "REPL");
        assert_eq!(split_location("x.clrs:10:2"), ("x.clrs".to_string(), Pos::new(10, 2)));
        assert_eq!(split_location("x.clrs"), ("x.clrs".to_string(), Pos::NONE));
    }

    #[test]
    fn suggests_close_names_only() {
        assert_eq!(similar("hh", ["h", "w", "area"]), Some("h"));
        assert_eq!(similar("lenght", ["length", "left"]), Some("length"));
        assert_eq!(similar("frobnicate", ["map", "reduce"]), None);
    }
}
