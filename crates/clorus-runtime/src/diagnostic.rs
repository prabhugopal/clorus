//! An error as Clorus shows it (see docs/design/ERRORS.md): what went
//! wrong, where, the source there with the place marked, and notes and
//! help. Compile errors (the `clorus` crate) and uncaught exceptions (here,
//! in programs built ahead of time too) are shown alike.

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
    /// Lines under the source, each shown after `=` (`data: ...`).
    pub notes: Vec<String>,
    pub help: Vec<String>,
}

/// How many lines before the marked one are shown, for context.
const CONTEXT_LINES: usize = 2;

impl Diagnostic {
    /// The error as text, with the source shown when `source` is given.
    pub fn render(&self, source: Option<&str>) -> String {
        let mut lines = self.message.lines();
        let mut out = format!("error: {}\n", lines.next().unwrap_or_default());
        let mut notes: Vec<String> =
            lines
                .map(str::trim)
                .filter(|l| !l.is_empty())
                // A line with its own label keeps it.
                .map(|l| if l.starts_with("note:") || l.starts_with("help:") { l.to_string() } else { format!("note: {l}") })
                .collect();
        notes.extend(self.notes.iter().cloned());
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
            out.push_str(&format!("{pad} = {note}\n"));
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

/// The column (from 0) `column` (from 1) is displayed at on a line whose
/// tabs are shown as four spaces.
fn display_column(line: &str, column: usize) -> usize {
    line.chars().take(column.saturating_sub(1)).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}


/// How many characters the call that starts at `column` (from 1) of
/// `line` covers on it: to its closing paren, or to the end of the line
/// when it goes on past it. Strings and characters are skipped.
pub fn call_width(line: &str, column: usize) -> usize {
    let chars: Vec<char> = line.chars().skip(column.saturating_sub(1)).collect();
    if chars.first() != Some(&'(') {
        return chars.iter().take_while(|c| !c.is_whitespace() && !"()[]{}".contains(**c)).count().max(1);
    }
    let (mut depth, mut i) = (0usize, 0usize);
    while i < chars.len() {
        match chars[i] {
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    i += if chars[i] == '\\' { 2 } else { 1 };
                }
            }
            '\\' => i += 1,
            ';' => break,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    line.trim_end().chars().count().saturating_sub(column.saturating_sub(1)).max(1)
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
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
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
    fn renders_rust_style() {
        let diagnostic = Diagnostic {
            message: "Unable to resolve symbol: hh in this context".into(),
            file: "src/area.clrs".into(),
            mark: Mark { line: 3, column: 8, width: 2, label: Some("not found in this scope".into()) },
            notes: Vec::new(),
            form_line: 2,
            help: vec!["a local with a similar name exists: `h`".into()],
        };
        assert_eq!(
            diagnostic.render(Some(AREA)),
            "error: Unable to resolve symbol: hh in this context
 --> src/area.clrs:3:8
  |
2 | (defn area [w h]
3 |   (* w hh))
  |        ^^ not found in this scope
  |
  = help: a local with a similar name exists: `h`"
        );
    }

    #[test]
    fn a_message_line_with_its_own_label_keeps_it() {
        let diagnostic = Diagnostic {
            message: "mismatched types\n  note: expected `f64`\n  help: convert it\nfound `i64`".into(),
            file: "src/area.clrs".into(),
            mark: Mark { line: 2, column: 1, width: 1, label: None },
            notes: Vec::new(),
            form_line: 2,
            help: Vec::new(),
        };
        let rendered = diagnostic.render(None);
        assert!(rendered.ends_with("= note: expected `f64`\n  = help: convert it\n  = note: found `i64`"), "{rendered}");
    }

    #[test]
    fn measures_a_call_on_its_line() {
        assert_eq!(call_width("  (inc (get {:a 1} s)))", 3), 20);
        assert_eq!(call_width("  (str \"(\" x)", 3), 11);
        assert_eq!(call_width("  (f a", 3), 4);
    }
}
