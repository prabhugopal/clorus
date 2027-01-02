//! What `rustc` said of a build or a probe it refused: each call's errors,
//! in its words, and what they say a call needs (a type, an argument).

use crate::*;

/// Codes of the errors that say a value borrows another for longer than
/// the call: what a handle cannot hold.
pub(crate) const BORROWING: &[&str] = &["E0597", "E0716", "E0515", "E0521", "E0310", "E0759", "E0505"];

/// How an adapter returns its call's value: kept (converted, or a handle),
/// or, for a value that borrows what the call was given or called on, used
/// during the call (`returned_in_call!`): a future awaited, an iterator's
/// items walked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Returning {
    #[default]
    Kept,
    #[serde(alias = "Items")]
    InCall,
}

impl Returning {
    /// The macro returning a value this way. A value kept is returned as
    /// a vector of its items when `tuple` says the call returns a tuple
    /// (see `clorus::RustCall::tuple`); one used in the call, always.
    pub(crate) fn returned(self, value: &str, tuple: bool) -> String {
        match self {
            Returning::Kept if tuple => format!("clorus_interop::returned!(tuple: {value})"),
            Returning::Kept => format!("clorus_interop::returned!({value})"),
            Returning::InCall => format!("clorus_interop::returned_in_call!({value})"),
        }
    }
}

/// Why the field `who` (`Route.path`) cannot be read: its value is borrowed
/// from the value it is a field of, and cannot be copied out.
pub(crate) fn field_refusal(who: &str) -> String {
    format!("the field {who} cannot be read: its value cannot be copied out (its type is not Clone), and Clorus cannot hold a reference into the value it is a field of")
}

/// Why a call whose value borrows what it was given cannot be returned:
/// `who` names the call, `walked` says whether it was tried used during
/// the call, `method` whether it is a method's, whose value a method
/// called on it where it is made uses in one call (see
/// `clorus::RustCall::chained`).
pub(crate) fn borrowing_refusal(who: &str, walked: bool, method: bool) -> String {
    let not_items =
        if walked { ", and it is neither a future Clorus could await during the call nor an iterator whose items it could copy out" } else { "" };
    let chain = if method {
        "; a method called on it where it is made, as in (.as-str (.find re text)), uses it during the one call"
    } else {
        ""
    };
    format!("{who} returns a value that borrows what it is called on or given, which Clorus cannot hold{not_items}{chain}")
}

/// What `rustc` said of an adapter it rejected.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rejected {
    /// Its errors, as `rustc` worded them.
    pub said: String,
    /// The same, each naming the line of code it points at: what a
    /// function the program writes in Rust is told (its code is the
    /// program's, where an adapter's is generated).
    pub said_with_code: String,
    /// The arguments (from 1) whose type `rustc` could not tell: a generic
    /// parameter's, which probing settles (see `BridgeHost`).
    pub open: BTreeSet<usize>,
    /// The arguments (from 1) whose parameter is a type Clorus does not
    /// convert to (a `Point` by value): a handle's value is passed, copied.
    pub copied: BTreeSet<usize>,
    /// The arguments whose parameter is a `&'static str` (gpui's
    /// `debug_bounds`), which a Clorus string, lent for the call, is not:
    /// it is passed interned (see `clorus_interop::interned`).
    pub statics: BTreeSet<usize>,
    /// Its errors' codes (`E0599`).
    pub codes: BTreeSet<String>,
    /// The type `rustc` found where it expected another, when it said so:
    /// how a witness names a type (see `methods`).
    pub found: Option<String>,
    /// The arguments whose parameter is a closure in a box or behind a
    /// reference (`Box<dyn Fn(i64) -> i64>`): how a closure is wrapped for
    /// it (see `closure_wrapper`).
    pub wrapped: BTreeMap<usize, &'static str>,
    /// The arguments whose parameter is a plain function pointer (`fn(i64)
    /// -> i64`), by its type: no Clorus function can be one.
    pub pointers: BTreeMap<usize, String>,
    /// The traits `rustc` suggests importing (`gpui::Styled`): a method of
    /// a trait not in scope, which the type implements.
    pub imports: Vec<String>,
    /// Whether its call is probed passing a collection as a `Vec` of each
    /// type its items are passed as (see `ways::COLLECTED_ALSO`): once no
    /// first way settles it.
    pub more_collections: bool,
}

/// The code an error at an argument that must be a `&'static str` is kept
/// as (see `Rejected::statics`): not a borrow of the call's value.
pub(crate) const STATIC_ARGUMENT: &str = "static-argument";

/// The code a probe that is not Rust is rejected with (see
/// `building::check`): an error of its own, which rules its way out.
pub(crate) const MALFORMED: &str = "malformed";

impl Rejected {
    /// Whether it says the call's value borrows what the call was given or
    /// called on, for longer than the call.
    pub(crate) fn borrows(&self) -> bool {
        self.codes.iter().any(|code| BORROWING.contains(&code.as_str()))
    }

    /// What a probe that is not Rust is rejected with, unchecked.
    pub(crate) fn malformed() -> Self {
        let said = "the generated Rust is not Rust".to_string();
        Rejected { said_with_code: said.clone(), said, codes: BTreeSet::from([MALFORMED.to_string()]), ..Rejected::default() }
    }
}

/// Why a bridge did not build.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildError {
    /// What `rustc` said of each adapter it rejected, by symbol.
    pub adapters: BTreeMap<String, Rejected>,
    /// Cargo's report, for a failure no adapter explains.
    pub report: String,
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.adapters.is_empty() {
            write!(f, "the Rust bridge does not compile:\n{}", self.report)
        } else {
            let messages: Vec<&str> = self.adapters.values().map(|r| r.said.as_str()).collect();
            write!(f, "{}", messages.join("\n"))
        }
    }
}

/// The type an "the trait bound `T: Trait` is not satisfied" error names.
pub(crate) fn unsatisfied_type(message: &str) -> Option<&str> {
    let rest = message.strip_prefix("the trait bound `")?;
    // The type ends at the `: ` before the trait, outside any brackets (a
    // closure's `->` closes none).
    let mut depth = 0i32;
    for (at, c) in rest.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if rest[..at].ends_with('-') => {}
            '>' | ')' | ']' => depth -= 1,
            ':' if depth == 0 && rest[at..].starts_with(": ") => return Some(&rest[..at]),
            _ => {}
        }
    }
    None
}

/// Whether a type as `rustc` prints it is one it could not infer: one
/// holding a `_` that is not part of a name (`Result<_, _>`), an `impl
/// Trait` parameter's (`impl AsyncFn(i64) -> i64`), which is generic too,
/// or the type inference falls back to (`!`, or `()` in older editions),
/// which no parameter a value is passed to has.
pub(crate) fn uninferred(ty: &str) -> bool {
    if ty == "!" || ty == "()" || ty.starts_with("impl ") {
        return true;
    }
    let bytes = ty.as_bytes();
    // A `_` standing alone, not in a name nor the lifetime `'_`.
    let part_of_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    bytes.iter().enumerate().any(|(at, b)| {
        *b == b'_'
            && (at == 0 || !(part_of_name(bytes[at - 1]) || bytes[at - 1] == b'\''))
            && bytes.get(at + 1).is_none_or(|n| !part_of_name(*n))
    })
}

impl Rejected {
    /// The arguments a probe settles: those whose type `rustc` could not
    /// tell, and those passed as copies.
    pub fn passed(&self) -> Vec<usize> {
        let mut passed: BTreeSet<usize> = self.open.union(&self.copied).copied().collect();
        passed.extend(&self.statics);
        passed.into_iter().collect()
    }

    /// It with the arguments `refusals` (of probes settling it) say more of:
    /// none when they name no argument it left to Rust. An error at one
    /// argument may hide another's, until the first is passed as it takes
    /// (gpui's `open_window`, whose options say nothing of its closure).
    pub fn widened<'r>(&self, refusals: impl IntoIterator<Item = &'r Rejected>) -> Option<Rejected> {
        let mut wider = self.clone();
        for refusal in refusals {
            wider.open.extend(refusal.open.iter().filter(|i| !self.copied.contains(i)));
            wider.copied.extend(refusal.copied.iter().filter(|i| !self.open.contains(i)));
            wider.statics.extend(&refusal.statics);
            for (i, wrapper) in &refusal.wrapped {
                wider.wrapped.entry(*i).or_insert(wrapper);
            }
            for (i, pointer) in &refusal.pointers {
                wider.pointers.entry(*i).or_insert_with(|| pointer.clone());
            }
        }
        (wider.passed().len() > self.passed().len()).then_some(wider)
    }

    /// The arguments passed as copies: those `rustc` named a type for and
    /// could tell.
    pub fn copies(&self) -> BTreeSet<usize> {
        self.copied.difference(&self.open).copied().collect()
    }

    /// How its open arguments may be passed, beside the program's reifies
    /// (`reified`) and, when the crates use serde, as data.
    pub(crate) fn passing(&self, reified: &[String], data: bool) -> Passing {
        Passing {
            copied: self.copies(),
            statics: self.statics.clone(),
            named: named_types(&self.said),
            reified: reified.to_vec(),
            data,
            wrapped: self.wrapped.clone(),
            likes: Vec::new(),
            likes_at: BTreeMap::new(),
            returns: BTreeMap::new(),
            known: BTreeMap::new(),
            more_collections: self.more_collections,
        }
    }

    /// The same, probed with more collection types, when it is not yet
    /// and one of its `open` arguments may be a collection (passed as
    /// `passing` says).
    pub(crate) fn with_more_collections(&self, open: &[usize], passing: &Passing) -> Option<Rejected> {
        (!self.more_collections && crate::ways::takes_collections(open, passing)).then(|| Rejected { more_collections: true, ..self.clone() })
    }
}

impl From<String> for BuildError {
    fn from(report: String) -> Self {
        BuildError { adapters: BTreeMap::new(), report }
    }
}

/// What `rustc` says of `probes` (Rust items, by name), built with
/// `spec`'s dependencies and adapters: `cargo check`, once, over all of
/// them. A probe it rejected is in the result, with what it said.
/// What names a directory to keep each check's probes in, for working on
/// the bridge: the source checked and what `rustc` said of it, numbered in
/// the order they ran.
pub(crate) const KEEP_PROBES: &str = "CLORUS_BRIDGE_PROBES";

pub(crate) fn keep_probes(lib_rs: &str, said: &[u8]) {
    let Some(dir) = std::env::var_os(KEEP_PROBES).map(PathBuf::from) else { return };
    let _ = fs::create_dir_all(&dir);
    let n = fs::read_dir(&dir).map(|entries| entries.count() / 2).unwrap_or(0);
    let _ = fs::write(dir.join(format!("{n:03}.rs")), lib_rs);
    let _ = fs::write(dir.join(format!("{n:03}.json")), said);
}

/// What Cargo's JSON messages say was wrong: each rejected adapter's errors,
/// by symbol, as `rustc` worded them (without the generated code, which is
/// not the user's).
pub(crate) fn rejected(json: &str, stderr: &str, lib_rs: &str, lines: &[(usize, usize, String)]) -> BuildError {
    let mut adapters: BTreeMap<String, Rejected> = BTreeMap::new();
    let mut other = Vec::new();
    for line in json.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if message["reason"] != "compiler-message" || message["message"]["level"] != "error" {
            continue;
        }
        let diagnostic = &message["message"];
        let mut text = diagnostic["message"].as_str().unwrap_or("").to_string();
        let mut imports = Vec::new();
        for child in diagnostic["children"].as_array().into_iter().flatten() {
            if let (Some(level), Some(note)) = (child["level"].as_str(), child["message"].as_str()) {
                if matches!(level, "help" | "note") && !note.is_empty() {
                    text.push_str(&format!("\n  {level}: {note}"));
                }
            }
            // `use gpui::Styled;`, suggested for a method of a trait not in
            // scope.
            for span in child["spans"].as_array().into_iter().flatten() {
                let suggested = span["suggested_replacement"].as_str().unwrap_or("").trim();
                if let Some(path) = suggested.strip_prefix("use ").and_then(|p| p.strip_suffix(';')) {
                    if !imports.iter().any(|i| i == path) {
                        imports.push(path.to_string());
                    }
                }
            }
        }
        // The primary span in the bridge's code: in a macro's expansion
        // (`returned!`), where the macro is called.
        let primary = diagnostic["spans"].as_array().into_iter().flatten().filter(|span| span["is_primary"] == true).find_map(|span| {
            let mut span = span;
            while span["file_name"] != "src/lib.rs" {
                span = span.get("expansion").and_then(|e| e.get("span")).filter(|s| !s.is_null())?;
            }
            Some(span)
        });
        let line_of = primary.and_then(|span| span["line_start"].as_u64()).map(|l| l as usize);
        let code = diagnostic["code"]["code"].as_str().map(str::to_string);
        // "expected `()`, found `Handle<Point>`": what a witness says. A
        // long type the label shortens with `_` (`Handle<Zip<IntoIter<i64>,
        // _>>`) is whole in the note under it ("found struct `...`").
        let found = primary.and_then(|span| span["label"].as_str()).and_then(|label| {
            let (_, found) = label.split_once("found `")?;
            Some(found.strip_suffix('`').unwrap_or(found).to_string())
        });
        let found = match found {
            Some(short) if uninferred(&short) => noted_found(diagnostic).filter(|whole| !uninferred(whole)).or(Some(short)),
            found => found,
        };
        // A type too long even for the note (`Handle<CoreWrapper<_>>`,
        // sha2's `Sha256`) is whole in the file `rustc` wrote it to.
        let found = match found {
            Some(short) if short.contains("...") || uninferred(&short) => written_type(diagnostic, &short).or(Some(short)),
            found => found,
        };
        // The argument the error is about, when it points at one: its
        // `arg_at(&Arg::new(aN, ...))`. (The span may cover the call, or
        // only its path.)
        let argument = primary.and_then(|span| {
            let start = span["byte_start"].as_u64()? as usize;
            let text = lib_rs.get(start..)?;
            // Or its `Arg` itself, a temporary an error says is dropped
            // while borrowed (`&'static str`'s).
            let rest = text.strip_prefix("clorus_interop::arg_at").or_else(|| text.starts_with(ARG_NEW).then_some(text))?;
            let line = rest.lines().next()?;
            let at = line.find(ARG_NEW)? + ARG_NEW.len();
            let digits: String = line[at..].chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<usize>().ok()
        });
        match line_of.and_then(|l| lines.iter().find(|(first, last, _)| (*first..=*last).contains(&l))) {
            Some((_, _, symbol)) => {
                let entry = adapters.entry(symbol.clone()).or_default();
                if !entry.said.is_empty() {
                    entry.said.push('\n');
                    entry.said_with_code.push('\n');
                }
                entry.said.push_str(&text);
                // The code after the error's first line: `mismatched types,
                // in `xs.len()``, then its notes.
                let (first, notes) = text.split_once('\n').unwrap_or((&text, ""));
                entry.said_with_code.push_str(first);
                let code_line = primary.and_then(|span| span["text"][0]["text"].as_str()).map(str::trim).filter(|l| !l.is_empty());
                if let Some(code_line) = code_line {
                    entry.said_with_code.push_str(&format!(", in `{code_line}`"));
                }
                if !notes.is_empty() {
                    entry.said_with_code.push('\n');
                    entry.said_with_code.push_str(notes);
                }
                // A parameter of a type Clorus does not convert to (`rustc`
                // names it, unsatisfied by `FromArg`, or its items by
                // `FromClorus`: a `Vec<Person>`) takes a copy of a handle's
                // value; one of a type it cannot tell is probed for.
                // A trait object (`&dyn Shape`) is probed for too: a reify
                // is passed as one.
                let unconvertible = code.as_deref() == Some("E0277")
                    && diagnostic["message"].as_str().is_some_and(|m| m.contains("FromArg<") || m.contains("FromClorus<"))
                    && unsatisfied_type(&text).is_some_and(|ty| !uninferred(ty) && !ty.contains("dyn "));
                let pointer = unsatisfied_type(&text).filter(|ty| is_fn_pointer(ty));
                if let (Some(argument), Some(ty), true) = (argument, pointer, code.as_deref() == Some("E0277")) {
                    entry.pointers.insert(argument, ty.to_string());
                }
                // An argument that must live for the program, as a
                // `&'static str` must: a string lent for the call does not.
                // The Rust call written in the adapter requires it, not
                // Clorus holding what the call returns (`evens`' iterator,
                // which borrows the vector: its requirement is in
                // `clorus_interop`'s code, a value that borrows).
                let needs_static = code.as_deref().is_some_and(|c| c == "E0716" || c == "E0597")
                    && diagnostic["spans"].as_array().into_iter().flatten().any(|span| {
                        span["file_name"] == "src/lib.rs"
                            && span["label"].as_str().is_some_and(|l| l.contains("borrow lasts for `'static`"))
                    });
                match (argument, unconvertible) {
                    (Some(argument), _) if needs_static => {
                        entry.statics.insert(argument);
                        // No borrowing of the call's value, which `codes`
                        // would say: its own code, which nothing rules out.
                        entry.codes.insert(STATIC_ARGUMENT.to_string());
                        continue;
                    }
                    (Some(argument), true) => {
                        entry.copied.insert(argument);
                    }
                    (Some(argument), _) => {
                        entry.open.insert(argument);
                        if let Some(wrapper) = unsatisfied_type(&text).and_then(closure_wrapper) {
                            entry.wrapped.insert(argument, wrapper);
                        }
                    }
                    _ => {}
                }
                entry.codes.extend(code);
                for import in imports {
                    if !entry.imports.contains(&import) {
                        entry.imports.push(import);
                    }
                }
                if entry.found.is_none() {
                    entry.found = found;
                }
            }
            None => other.push(diagnostic["rendered"].as_str().unwrap_or(&text).to_string()),
        }
    }
    let report = if other.is_empty() { stderr.trim_end().to_string() } else { other.join("\n") };
    BuildError { adapters, report }
}

/// The type a mismatch's note says was found, whole: its "found struct
/// `...`" line.
/// The whole type `short` shortens with `...` or `_`, from the file `rustc`
/// says it wrote long types to ("the full name for the type has been written
/// to '...'"): the one that starts as `short` does, its paths as `short`
/// names them (the boundary crate's `Handle`, unqualified).
fn written_type(diagnostic: &serde_json::Value, short: &str) -> Option<String> {
    const WRITTEN: &str = "the full name for the type has been written to '";
    let path = diagnostic["children"].as_array()?.iter().find_map(|child| {
        let message = child["message"].as_str()?;
        let (_, rest) = message.split_once(WRITTEN)?;
        Some(rest.split_once('\'').map_or(rest, |(path, _)| path).to_string())
    })?;
    let text = std::fs::read_to_string(path).ok()?;
    let start = unqualified(&short[..short.find("...").or_else(|| short.find("<_").map(|at| at + 1))?]);
    // The file names a type's paths as it likes (`geo::kits::Layered`
    // where the note says `Layered`): they are compared without them.
    text.lines()
        .map(|line| line.trim().replace("clorus_interop::dispatch::", "").replace("clorus_interop::", ""))
        .find(|whole| unqualified(whole).starts_with(&start) && !whole.contains("..."))
}

/// `ty` with the paths of the names in it left out: `Handle<Layered<u8>>`
/// of `Handle<geo::kits::Layered<u8>>`.
fn unqualified(ty: &str) -> String {
    let mut out = String::new();
    let mut name = String::new();
    for c in ty.chars() {
        if c.is_alphanumeric() || c == '_' || c == ':' {
            name.push(c);
        } else {
            out.push_str(name.rsplit("::").next().unwrap_or(&name));
            name.clear();
            out.push(c);
        }
    }
    out.push_str(name.rsplit("::").next().unwrap_or(&name));
    out
}

fn noted_found(diagnostic: &serde_json::Value) -> Option<String> {
    diagnostic["children"].as_array()?.iter().filter(|child| child["level"] == "note").find_map(|child| {
        let line = child["message"].as_str()?.lines().map(str::trim).find(|line| line.starts_with("found "))?;
        let (start, end) = (line.find('`')?, line.rfind('`')?);
        (end > start + 1).then(|| line[start + 1..end].to_string())
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_too_long_to_print_is_read_whole_from_the_file_rustc_wrote() {
        assert_eq!(unqualified("Handle<geo::kits::Layered<u8, std::vec::Vec<i64>>>"), "Handle<Layered<u8, Vec<i64>>>");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("long-type.txt");
        std::fs::write(&file, "clorus_interop::dispatch::Handle<geo::kits::Layered<geo::kits::Layered<u8, u16>, u32>>\n").unwrap();
        let diagnostic = serde_json::json!({ "children": [
            { "level": "note", "message": "expected unit type `()`\n   found struct `Handle<Layered<Layered<_, _>, _>>`" },
            { "level": "note", "message": format!("the full name for the type has been written to '{}'", file.display()) },
        ]});
        assert_eq!(
            written_type(&diagnostic, "Handle<Layered<_, _>>").as_deref(),
            Some("Handle<geo::kits::Layered<geo::kits::Layered<u8, u16>, u32>>")
        );
        // Another type in the file is not this one.
        assert_eq!(written_type(&diagnostic, "Handle<Other<_>>"), None);
    }

    #[test]
    fn a_borrowing_value_is_used_in_its_call_or_refused_saying_why() {
        assert_eq!(Returning::Kept.returned("f(x)", false), "clorus_interop::returned!(f(x))");
        assert_eq!(Returning::InCall.returned("f(x)", false), "clorus_interop::returned_in_call!(f(x))");
        assert_eq!(Returning::Kept.returned("f(x)", true), "clorus_interop::returned!(tuple: f(x))");
        assert_eq!(Returning::InCall.returned("f(x)", true), "clorus_interop::returned_in_call!(f(x))");
        let borrowing = Rejected { codes: ["E0597".to_string()].into(), ..Rejected::default() };
        let other = Rejected { codes: ["E0308".to_string()].into(), ..Rejected::default() };
        assert!(borrowing.borrows() && !other.borrows());
        assert_eq!(
            borrowing_refusal("Point.view", true, false),
            "Point.view returns a value that borrows what it is called on or given, which Clorus cannot hold, \
             and it is neither a future Clorus could await during the call nor an iterator whose items it could copy out"
        );
        assert!(!borrowing_refusal("Point.view", false, false).contains("iterator"));
        assert!(borrowing_refusal("Point.view", false, true).ends_with("uses it during the one call"));
    }

    #[test]
    fn a_long_found_type_is_read_whole_from_its_note() {
        let diagnostic = serde_json::json!({"children": [
            {"level": "note", "message": "expected unit type `()`\n   found struct `clorus_interop::dispatch::Handle<Zip<std::vec::IntoIter<i64>, std::vec::IntoIter<i64>>>`"}
        ]});
        assert_eq!(
            noted_found(&diagnostic).as_deref(),
            Some("clorus_interop::dispatch::Handle<Zip<std::vec::IntoIter<i64>, std::vec::IntoIter<i64>>>")
        );
        assert_eq!(noted_found(&serde_json::json!({"children": []})), None);
    }
}
