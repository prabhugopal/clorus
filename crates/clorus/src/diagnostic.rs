//! Errors as Clorus shows them (see docs/design/ERRORS.md): what went wrong,
//! where, the source there with the place marked, and how to fix it.
//!
//! ```text
//! error: Unable to resolve symbol: hh in this context
//!  --> src/area.clr:3:8
//!   |
//! 2 | (defn area [w h]
//! 3 |   (* w hh))
//!   |        ^^ not found in this scope
//!   |
//!   = help: a local with a similar name exists: `h`
//! ```

use clorus_syntax::lexer::{Lexer, Token};
use clorus_syntax::pos::Pos;

/// A part of the source an error is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub line: usize,
    pub column: usize,
    /// How many characters it covers on its line (at least one).
    pub width: usize,
    pub label: Option<String>,
}

/// One error, ready to show.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub message: String,
    pub file: String,
    pub mark: Mark,
    /// The first line of the top-level form the error is in: context is
    /// not shown from before it.
    pub form_line: usize,
    pub help: Vec<String>,
}

/// How many lines before the marked one are shown, for context.
const CONTEXT_LINES: usize = 2;

impl Diagnostic {
    /// The error as text, with the source shown when `source` is given.
    pub fn render(&self, source: Option<&str>) -> String {
        let mut lines = self.message.lines();
        let mut out = format!("error: {}\n", lines.next().unwrap_or_default());
        let notes: Vec<&str> = lines.filter(|l| !l.trim().is_empty()).collect();
        let at = format!("{}:{}:{}", self.file, self.mark.line, self.mark.column);
        let shown = source.and_then(|source| self.snippet(source));
        let gutter = shown.as_ref().map_or(1, |(first, lines)| (first + lines.len() - 1).to_string().len());
        let pad = " ".repeat(gutter);
        out.push_str(&format!("{pad}--> {at}\n"));
        if let Some((first, shown)) = &shown {
            out.push_str(&format!("{pad} |\n"));
            for (i, text) in shown.iter().enumerate() {
                let line = format!("{:>gutter$} | {}", first + i, text.replace('\t', "    "));
                out.push_str(line.trim_end());
                out.push('\n');
            }
            let marked = shown.last().expect("the marked line is shown");
            let column = display_column(marked, self.mark.column);
            let label = self.mark.label.as_deref().map(|l| format!(" {l}")).unwrap_or_default();
            out.push_str(&format!("{pad} | {}{}{label}\n", " ".repeat(column), "^".repeat(self.mark.width.max(1))));
        }
        if !notes.is_empty() || !self.help.is_empty() {
            out.push_str(&format!("{pad} |\n"));
        }
        for note in notes {
            out.push_str(&format!("{pad} = note: {}\n", note.trim()));
        }
        for help in &self.help {
            out.push_str(&format!("{pad} = help: {help}\n"));
        }
        out.trim_end().to_string()
    }

    /// The lines shown: the marked one and up to `CONTEXT_LINES` before it
    /// within its top-level form; and the number of the first.
    fn snippet(&self, source: &str) -> Option<(usize, Vec<String>)> {
        let all: Vec<&str> = source.lines().collect();
        if self.mark.line == 0 || self.mark.line > all.len() {
            return None;
        }
        let first = self.mark.line.saturating_sub(CONTEXT_LINES).max(self.form_line.min(self.mark.line)).max(1);
        Some((first, all[first - 1..self.mark.line].iter().map(|l| l.to_string()).collect()))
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
) -> String {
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
    Diagnostic { message: message.to_string(), file, mark: at, form_line: form.line as usize, help }
        .render(read.as_deref())
}

/// An error reading source at `at` (`path:line:column`) in `source` (read
/// from the path when not given), in a form that starts on `form_line`
/// (context is shown from there).
pub fn reading(at: &str, source: Option<&str>, message: &str, form_line: usize) -> String {
    let (file, pos) = split_location(at);
    let read = source.map(str::to_string).or_else(|| std::fs::read_to_string(&file).ok());
    let mark = Mark { line: pos.line as usize, column: pos.column as usize, width: 1, label: None };
    let form_line = if form_line == 0 { pos.line as usize } else { form_line };
    Diagnostic { message: message.to_string(), file, mark, form_line, help: Vec::new() }.render(read.as_deref())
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

/// The column (from 0) `column` (from 1) is displayed at on a line whose
/// tabs are shown as four spaces.
fn display_column(line: &str, column: usize) -> usize {
    line.chars().take(column.saturating_sub(1)).map(|c| if c == '\t' { 4 } else { 1 }).sum()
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

/// The name in `candidates` closest to `name`, when one is close enough to
/// be a likely misspelling: within a third of its length in edits.
pub fn similar<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (name.chars().count() / 3).max(1);
    candidates
        .into_iter()
        .filter(|c| *c != name)
        .map(|c| (edits(name, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by(|(a, x), (b, y)| a.cmp(b).then(x.len().cmp(&y.len())).then(x.cmp(y)))
        .map(|(_, c)| c)
}

/// The edits (insert, delete, substitute, swap two neighbours) that turn
/// `a` into `b`.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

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

    #[test]
    fn renders_rust_style() {
        let diagnostic = Diagnostic {
            message: "Unable to resolve symbol: hh in this context".into(),
            file: "src/area.clr".into(),
            mark: Mark { label: Some("not found in this scope".into()), ..mark(AREA, Pos::new(3, 3), Some("hh")) },
            form_line: 2,
            help: vec!["a local with a similar name exists: `h`".into()],
        };
        assert_eq!(
            diagnostic.render(Some(AREA)),
            "error: Unable to resolve symbol: hh in this context
 --> src/area.clr:3:8
  |
2 | (defn area [w h]
3 |   (* w hh))
  |        ^^ not found in this scope
  |
  = help: a local with a similar name exists: `h`"
        );
    }

    #[test]
    fn suggests_close_names_only() {
        assert_eq!(similar("hh", ["h", "w", "area"]), Some("h"));
        assert_eq!(similar("lenght", ["length", "left"]), Some("length"));
        assert_eq!(similar("frobnicate", ["map", "reduce"]), None);
    }
}
