//! A crate's contract: its `.clri` interface file, as OCaml's `.mli` is a
//! module's. Optional, and advanced: without one, every public item
//! `rustc` accepts is callable. With one, a program calls only what it
//! lists, by the names it gives, and the types it states are checked by
//! `rustc` (and settle generic arguments without probing).
//!
//! ```clojure
//! (interface counters
//!   (fn add [f64 f64] f64)
//!   (fn greet [&str] String)
//!   (fn checked-counter :as make-counter)
//!   (type Counter
//!     (fn new [i64] Counter)
//!     (method bump)
//!     (method reset)))
//! ```
//!
//! A function is `(fn name)`, then optionally `:as alias`, its parameters'
//! types (a vector) and its return type. A type is a symbol, or a string of
//! Rust for what a symbol cannot spell (`"(f64, f64)"`, `"&mut [u8]"`). A
//! `(type T ...)` lists `T`'s associated functions, as functions, and the
//! methods a program may call on its values, by name (`(method bump)`); a
//! type of the crate without a `type` form has none a program may call.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::manifest::{InterfaceSpec, RustDependency};
use clorus_syntax::reader::{read_all, FileNamespace, Form};

/// One item a contract lists.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Its name in Rust, within its crate (`add`, `Counter::new`) or, for a
    /// method, within its type (`bump`).
    pub rust: String,
    /// The parameters' types, when stated: the receiver not among them.
    pub params: Option<Vec<String>>,
    /// The return type, when stated.
    pub returns: Option<String>,
    /// Where it is written: `interfaces/counters.clri:3`.
    pub at: String,
}

impl Item {
    /// The item as written, for errors: `(fn add [f64 f64] f64)`.
    pub fn signature(&self) -> String {
        let mut parts = vec![self.rust.clone()];
        if let Some(params) = &self.params {
            parts.push(format!("[{}]", params.join(" ")));
        }
        if let Some(returns) = &self.returns {
            parts.push(returns.clone());
        }
        parts.join(" ")
    }
}

/// A crate's `.clri`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Interface {
    /// The file, for errors.
    pub file: PathBuf,
    /// Functions and associated functions, by the name a program calls
    /// them by, as a Rust path within the crate (`make_counter`,
    /// `Counter::new`).
    functions: BTreeMap<String, Item>,
    /// Methods, by type name (its last segment) and then by name.
    methods: BTreeMap<String, BTreeMap<String, Item>>,
}

/// What a contract says of a call.
#[derive(Debug, PartialEq)]
pub enum Lookup<'a> {
    /// The crate has no contract: anything public is callable.
    Free,
    /// Listed, as this.
    Listed(&'a Item),
    /// Not listed: the error saying so.
    Unlisted(String),
}

/// Every contract of a project's dependencies, by crate (its Rust name).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contracts {
    crates: BTreeMap<String, Interface>,
}

impl Contracts {
    /// The contracts `files` name, by crate (Rust name).
    pub fn load(files: &BTreeMap<String, PathBuf>) -> Result<Contracts, String> {
        let mut crates = BTreeMap::new();
        for (name, file) in files {
            let text = std::fs::read_to_string(file).map_err(|e| {
                format!("{}: cannot read the interface of `{name}`: {e}; write one with `clorus interface {name}`", file.display())
            })?;
            crates.insert(name.replace('-', "_"), parse(&text, file)?);
        }
        Ok(Contracts { crates })
    }

    pub fn is_empty(&self) -> bool {
        self.crates.is_empty()
    }

    /// What the contract says of a function at `path` (`counters::add`,
    /// `counters::Counter::new`), as the program writes it.
    pub fn function(&self, path: &str) -> Lookup<'_> {
        let Some((root, rest)) = path.split_once("::") else { return Lookup::Free };
        let Some(interface) = self.crates.get(root) else { return Lookup::Free };
        match interface.functions.get(rest) {
            Some(item) => Lookup::Listed(item),
            None => match interface.functions.iter().find(|(_, item)| item.rust == rest) {
                // Listed by another name.
                Some((called, item)) => {
                    Lookup::Unlisted(format!("{path} is called {root}::{called}, as {} names it", item.at))
                }
                None => Lookup::Unlisted(format!("{path} is not in {}", interface.file.display())),
            },
        }
    }

    /// The bridge's function saying whether its contracts let a method be
    /// called on a value: `clorus_contract_refuses(path, method)`, with the
    /// type's full name (`std::any::type_name`, exact where `rustc`'s
    /// messages shorten it) and the method's Rust name, is why not, when
    /// the type is of a crate with a contract that does not list it. None
    /// without contracts.
    pub fn guard_source(&self) -> Option<String> {
        if self.crates.is_empty() {
            return None;
        }
        let mut arms = String::new();
        for (name, interface) in &self.crates {
            let listed: Vec<String> = interface
                .methods
                .iter()
                .flat_map(|(ty, methods)| methods.keys().map(move |method| format!("({ty:?}, {method:?})")))
                .collect();
            let allowed = if listed.is_empty() { String::new() } else { format!("            {} => None,\n", listed.join(" | ")) };
            arms.push_str(&format!(
                "        {name:?} => match (short, method) {{\n{allowed}            \
                 _ => Some(format!(\"{{}}.{{}} is not in {{}}\", short, method.replace('_', \"-\"), {file:?})),\n        }},\n",
                file = interface.file.display().to_string(),
            ));
        }
        Some(format!(
            "/// What the project's contracts say of calling `method` on a value of\n\
             /// the type at `path`: why not, when they do not list it.\n\
             fn clorus_contract_refuses(path: &str, method: &str) -> Option<String> {{\n    \
             let plain = path.split('<').next().unwrap_or(path);\n    \
             let short = plain.rsplit(\"::\").next().unwrap_or(plain);\n    \
             match plain.split(\"::\").next().unwrap_or(plain) {{\n{arms}        _ => None,\n    }}\n}}\n"
        ))
    }
}

/// A function's signature, from what `rustc` said of it (`found fn item
/// `fn(f64, f64) -> f64 {counters::add}``): its parameters' types and its
/// return type (None: it returns nothing). None for a generic function,
/// whose types the program states.
pub fn signature(said: &str) -> Option<(Vec<String>, Option<String>)> {
    let (signature, generic) = witnessed(said)?;
    if generic {
        return None;
    }
    let signature = by_prelude_names(&signature);
    let (params, returns) = split_fn_type(&signature)?;
    Some((split_top_level(params), returns.map(str::to_string)))
}

/// A function type's parameters and return type (None: it returns
/// nothing), from `fn(A, B) -> R`: split at the `)` closing its own
/// parameters, as a type among them or its return type may be a function's
/// too (`fn(fn(i32) -> i32, u8) -> Box<dyn Fn(u8) -> u8>`).
pub(super) fn split_fn_type(signature: &str) -> Option<(&str, Option<&str>)> {
    let inner = signature.strip_prefix("fn(")?;
    let close = closing(inner)?;
    let (params, rest) = (&inner[..close], inner[close + 1..].trim());
    match rest.strip_prefix("->") {
        Some(returns) => Some((params, Some(returns.trim()))),
        None if rest.is_empty() => Some((params, None)),
        None => None,
    }
}

/// Where the bracket opened before `text` closes: the first `)`, `>` or
/// `]` at depth 0, the `>` of a `->` being no bracket.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut previous = ' ';
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if previous == '-' => {}
            ')' | '>' | ']' if depth == 0 => return Some(at),
            ')' | '>' | ']' => depth -= 1,
            _ => {}
        }
        previous = c;
    }
    None
}

/// The parameters (from 1) of a generic function whose types it leaves to
/// its caller, from what `rustc` said of it (`fn(_, &[_]) -> i64
/// {twice::<_>}`): those a call's argument settles, each a type with a `_`
/// in it.
pub fn generic_parameters(said: &str) -> Vec<usize> {
    let Some((signature, _)) = witnessed(said) else { return Vec::new() };
    let Some((params, _)) = split_fn_type(&signature) else { return Vec::new() };
    split_top_level(params).iter().enumerate().filter(|(_, p)| super::uninferred(p)).map(|(i, _)| i + 1).collect()
}

/// The function type `rustc` found for a `()` (lifetimes left out), and
/// whether its function is generic.
fn witnessed(said: &str) -> Option<(String, bool)> {
    let found = said.split("found fn item `").nth(1)?.lines().next()?.strip_suffix('`')?;
    let (signature, name) = found.rsplit_once(" {")?;
    let signature = without_lifetimes(signature.strip_prefix("for<").map_or(signature, |s| s.split_once("> ").map_or(s, |(_, rest)| rest)));
    Some((signature, name.contains("::<")))
}

/// Rust's prelude types by the names its code calls them (`String`), where
/// `rustc` spells their paths out because another crate has an item of the
/// name. (A crate whose own type shadows one is no longer matched by the
/// contract, which the next run says, at its line.)
pub(super) fn by_prelude_names(text: &str) -> String {
    const PRELUDE: [(&str, &str); 5] = [
        ("string::String", "String"),
        ("vec::Vec", "Vec"),
        ("option::Option", "Option"),
        ("result::Result", "Result"),
        ("boxed::Box", "Box"),
    ];
    let mut text = text.to_string();
    for (path, name) in PRELUDE {
        for root in ["std", "alloc", "core"] {
            let long = format!("{root}::{path}");
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(at) = rest.find(&long) {
                let before = rest[..at].chars().next_back();
                out.push_str(&rest[..at]);
                // A path of its own, not the end of a longer one.
                out.push_str(if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':') { &long } else { name });
                rest = &rest[at + long.len()..];
            }
            out.push_str(rest);
            text = out;
        }
    }
    text
}

/// A type with its lifetimes left out, as the bridge writes it: `&'a str`
/// as `&str`, `Context<'_, T>` as `Context<T>`, `Ref<'a>` as `Ref`,
/// `Box<dyn Fn() + 'a>` as `Box<dyn Fn()>`.
pub(super) fn without_lifetimes(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' && chars.peek().is_some_and(|n| n.is_alphabetic() || *n == '_') {
            while chars.peek().is_some_and(|n| n.is_alphanumeric() || *n == '_') {
                chars.next();
            }
            match chars.peek() {
                // A reference's: `&'a T`.
                Some(' ') => {
                    chars.next();
                }
                // A generic argument before others: `<'a, T>`.
                Some(',') if out.ends_with('<') || out.ends_with(", ") => {
                    chars.next();
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                }
                _ => {
                    // The only generic argument, or the last: `<'a>`, `<T, 'a>`.
                    if out.ends_with('<') && chars.peek() == Some(&'>') {
                        out.pop();
                        chars.next();
                    } else if out.ends_with(", ") && chars.peek() == Some(&'>') {
                        out.truncate(out.len() - 2);
                    } else if out.ends_with(" + ") {
                        // A bound: `dyn Fn() + 'a`.
                        out.truncate(out.len() - 3);
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `a, Vec<(b, c)>, d` as its three items.
pub(super) fn split_top_level(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let (mut depth, mut current, mut previous) = (0usize, String::new(), ' ');
    for c in text.chars() {
        let after = previous;
        previous = c;
        match c {
            '<' | '(' | '[' => depth += 1,
            // The `>` of a `->` closes nothing.
            '>' if after == '-' => {}
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        items.push(current.trim().to_string());
    }
    items
}

/// A type as a contract writes it: a symbol when one spells it, else a
/// string of Rust.
fn written_type(ty: &str) -> String {
    if !ty.is_empty() && ty.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '&')) {
        ty.to_string()
    } else {
        format!("{ty:?}")
    }
}

/// `(fn name [params] returns)`, the name as Clojure spells it.
pub fn function_item(name: &str, signature: Option<&(Vec<String>, Option<String>)>) -> String {
    let name = name.replace('_', "-");
    match signature {
        None => format!("(fn {name})"),
        Some((params, returns)) => {
            let params: Vec<String> = params.iter().map(|p| written_type(p)).collect();
            let returns = returns.as_deref().map(|r| format!(" {}", written_type(r))).unwrap_or_default();
            format!("(fn {name} [{}]{returns})", params.join(" "))
        }
    }
}

/// A contract's text: `functions`, then each type's items.
pub fn source(name: &str, functions: &[String], types: &BTreeMap<String, Vec<String>>) -> String {
    let mut out = format!(
        ";; What this program may call of {name}, written by `clorus interface {name}`\n\
         ;; from what it called when it last ran. Leave out what it should not\n\
         ;; call, rename with :as, and state the types of a generic function.\n\
         (interface {name}"
    );
    for function in functions {
        out.push_str(&format!("\n  {function}"));
    }
    for (ty, items) in types {
        out.push_str(&format!("\n  (type {ty}"));
        for item in items {
            out.push_str(&format!("\n    {item}"));
        }
        out.push(')');
    }
    out.push_str(")\n");
    out
}

/// The contract files of `dependencies` (paths absolute), by name: the
/// path an `interface` key names, or for `true`, the project's
/// `interfaces/<name>.clri`; within the project, relative to it (as errors
/// name them, from the directory a project runs in).
pub fn files(dependencies: &BTreeMap<String, RustDependency>, project_root: &Path) -> BTreeMap<String, PathBuf> {
    dependencies
        .iter()
        .filter_map(|(name, dependency)| {
            let file = match dependency.get_interface()? {
                InterfaceSpec::Path(path) => PathBuf::from(path),
                InterfaceSpec::Auto => project_root.join("interfaces").join(format!("{name}.clri")),
                InterfaceSpec::Disabled => return None,
            };
            let file = file.strip_prefix(project_root).map(Path::to_path_buf).unwrap_or(file);
            Some((name.clone(), file))
        })
        .collect()
}

fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

/// The interface `text` (of `file`) says.
pub fn parse(text: &str, file: &Path) -> Result<Interface, String> {
    let shown = file.display().to_string();
    let forms = read_all(text, &FileNamespace::new("user")).map_err(|e| format!("{shown}: {e}"))?;
    let [Form::List(items, pos)] = forms.as_slice() else {
        return Err(format!("{shown}: an interface file is one (interface crate-name ...) form"));
    };
    let at = |line: u32| format!("{shown}:{line}");
    match items.first() {
        Some(Form::Symbol(head)) if head == "interface" => {}
        _ => return Err(format!("{}: an interface file is one (interface crate-name ...) form", at(pos.line))),
    }
    let mut interface = Interface { file: file.to_path_buf(), ..Interface::default() };
    for form in items.iter().skip(2) {
        let Form::List(parts, pos) = form else {
            return Err(format!("{}: expected (fn ...), (method ...) or (type ...), got {form}", at(form.pos().line)));
        };
        match parts.first() {
            Some(Form::Symbol(head)) if head == "fn" => {
                let (name, item) = item(parts, &at(pos.line))?;
                interface.functions.insert(name, item);
            }
            Some(Form::Symbol(head)) if head == "type" => {
                let Some(Form::Symbol(type_name)) = parts.get(1) else {
                    return Err(format!("{}: a type is (type Name items...)", at(pos.line)));
                };
                let methods = interface.methods.entry(type_name.clone()).or_default();
                for member in &parts[2..] {
                    let Form::List(member_parts, member_pos) = member else {
                        return Err(format!("{}: expected (fn ...) or (method ...) in type {type_name}, got {member}", at(member.pos().line)));
                    };
                    let (name, mut item) = item(member_parts, &at(member_pos.line))?;
                    match member_parts.first() {
                        Some(Form::Symbol(head)) if head == "fn" => {
                            item.rust = format!("{type_name}::{}", item.rust);
                            interface.functions.insert(format!("{type_name}::{name}"), item);
                        }
                        Some(Form::Symbol(head)) if head == "method" => {
                            if member_parts.len() > 2 {
                                return Err(format!(
                                    "{}: a method is listed by its name alone, as (method {})",
                                    at(member_pos.line),
                                    item.rust.replace('_', "-")
                                ));
                            }
                            methods.insert(name, item);
                        }
                        _ => return Err(format!("{}: expected (fn ...) or (method ...) in type {type_name}", at(member_pos.line))),
                    }
                }
            }
            Some(Form::Symbol(head)) if head == "method" => {
                return Err(format!("{}: a method is listed in its (type Name ...)", at(pos.line)));
            }
            _ => return Err(format!("{}: expected (fn ...), (method ...) or (type ...), got {form}", at(pos.line))),
        }
    }
    Ok(interface)
}

/// `(fn name [:as alias] [params] [returns])`: the name a program calls it
/// by (Rust's spelling), and the item.
fn item(parts: &[Form], at: &str) -> Result<(String, Item), String> {
    let kind = match parts.first() {
        Some(Form::Symbol(kind)) => kind.clone(),
        _ => String::new(),
    };
    let Some(Form::Symbol(name)) = parts.get(1) else {
        return Err(format!("{at}: a {kind} is ({kind} name ...)"));
    };
    let mut rest = &parts[2..];
    let mut called = name.clone();
    if let [Form::Keyword(k), Form::Symbol(alias), more @ ..] = rest {
        if k == "as" {
            called = alias.clone();
            rest = more;
        }
    }
    let params = match rest.first() {
        Some(Form::Vector(types)) => {
            rest = &rest[1..];
            Some(types.iter().map(|t| type_of(t, at)).collect::<Result<Vec<_>, _>>()?)
        }
        _ => None,
    };
    let returns = match rest {
        [] => None,
        [t] => Some(type_of(t, at)?),
        _ => return Err(format!("{at}: ({kind} {name} ...) has more than [params] and a return type")),
    };
    Ok((rust_name(&called), Item { rust: rust_name(name), params, returns, at: at.to_string() }))
}

/// A type as written: a symbol, or a string of Rust.
fn type_of(form: &Form, at: &str) -> Result<String, String> {
    match form {
        Form::Symbol(s) | Form::String(s) => Ok(s.clone()),
        other => Err(format!("{at}: a type is a symbol or a string of Rust, not {other}")),
    }
}

#[cfg(test)]
mod tests {
    /// A function type among the parameters, or returned, is a type: its
    /// arrow and its parentheses neither end the signature nor split it.
    #[test]
    fn signatures_holding_function_types_split_where_their_own_parameters_end() {
        use super::{split_fn_type, split_top_level};
        assert_eq!(split_top_level("fn(i32, i32) -> i32, u8"), vec!["fn(i32, i32) -> i32", "u8"]);
        assert_eq!(split_top_level("&dyn Fn(u8) -> u8, Vec<(i32, i32)>"), vec!["&dyn Fn(u8) -> u8", "Vec<(i32, i32)>"]);
        assert_eq!(split_fn_type("fn(fn(i32, i32) -> i32, u8) -> u8"), Some(("fn(i32, i32) -> i32, u8", Some("u8"))));
        assert_eq!(split_fn_type("fn(&_) -> Box<dyn Fn(u8) -> u8>"), Some(("&_", Some("Box<dyn Fn(u8) -> u8>"))));
        assert_eq!(split_fn_type("fn(&_, Box<dyn Fn(i32) -> i32>)"), Some(("&_, Box<dyn Fn(i32) -> i32>", None)));
        assert_eq!(split_fn_type("fn()"), Some(("", None)));
        let said = "expected `()`, found fn item\n = note: found fn item `fn(fn(i32, i32) -> i32, u8) -> u8 {geo::apply}`";
        assert_eq!(super::signature(said), Some((vec!["fn(i32, i32) -> i32".to_string(), "u8".to_string()], Some("u8".to_string()))));
    }

    #[test]
    fn lifetimes_are_left_out_wherever_they_are() {
        use super::without_lifetimes as w;
        assert_eq!(w("&'a str"), "&str");
        assert_eq!(w("&'a mut Context<'_, Self>"), "&mut Context<Self>");
        assert_eq!(w("Ref<'a>"), "Ref");
        assert_eq!(w("Pair<T, 'a>"), "Pair<T>");
        assert_eq!(w("Map<'a, 'b, K>"), "Map<K>");
        assert_eq!(w("Box<dyn Fn(&str) + 'a>"), "Box<dyn Fn(&str)>");
        assert_eq!(w("Cow<'static, str>"), "Cow<str>");
        assert_eq!(w("&'static [u8]"), "&[u8]");
    }

    use super::*;

    const COUNTERS: &str = r#"(interface counters
  (fn add [f64 f64] f64)
  (fn greet [&str] String)
  (fn checked-counter :as make-counter)
  (fn pair ["(f64, f64)"])
  (type Counter
    (fn new [i64] Counter)
    (method bump)
    (method reset)))
"#;

    fn contracts() -> Contracts {
        let interface = parse(COUNTERS, Path::new("interfaces/counters.clri")).unwrap();
        Contracts { crates: [("counters".to_string(), interface)].into_iter().collect() }
    }

    #[test]
    fn functions_are_listed_by_the_name_a_program_calls_them_by() {
        let contracts = contracts();
        let Lookup::Listed(add) = contracts.function("counters::add") else { panic!() };
        assert_eq!((add.params.clone(), add.returns.clone()), (Some(vec!["f64".into(), "f64".into()]), Some("f64".into())));
        assert_eq!(add.at, "interfaces/counters.clri:2");
        let Lookup::Listed(renamed) = contracts.function("counters::make_counter") else { panic!() };
        assert_eq!((renamed.rust.as_str(), renamed.params.as_ref()), ("checked_counter", None));
        let Lookup::Listed(new) = contracts.function("counters::Counter::new") else { panic!() };
        assert_eq!(new.rust, "Counter::new");
        let Lookup::Listed(pair) = contracts.function("counters::pair") else { panic!() };
        assert_eq!(pair.params, Some(vec!["(f64, f64)".to_string()]));
        // The Rust name is no name a program calls a renamed item by.
        assert_eq!(
            contracts.function("counters::checked_counter"),
            Lookup::Unlisted("counters::checked_counter is called counters::make_counter, as interfaces/counters.clri:4 names it".into())
        );
        assert_eq!(
            contracts.function("counters::factorial"),
            Lookup::Unlisted("counters::factorial is not in interfaces/counters.clri".into())
        );
        assert_eq!(contracts.function("std::env::var"), Lookup::Free);
    }

    #[test]
    fn methods_are_listed_in_their_type_and_checked_by_the_bridge() {
        let guard = contracts().guard_source().unwrap();
        assert!(guard.contains(r#""counters" => match (short, method) {"#), "{guard}");
        assert!(guard.contains(r#"("Counter", "bump") | ("Counter", "reset") => None,"#), "{guard}");
        assert!(guard.contains(r#"short, method.replace('_', "-"), "interfaces/counters.clri"))"#), "{guard}");
        assert_eq!(Contracts::default().guard_source(), None);
    }

    #[test]
    fn a_signature_is_read_from_what_rustc_says() {
        let said = |found: &str| format!("mismatched types\n  note: expected unit type `()`\n     found fn item `{found}`");
        assert_eq!(signature(&said("fn(f64, f64) -> f64 {counters::add}")), Some((vec!["f64".into(), "f64".into()], Some("f64".into()))));
        assert_eq!(
            signature(&said("for<'a> fn(&'a str) -> std::string::String {greet}")),
            Some((vec!["&str".into()], Some("String".into())))
        );
        assert_eq!(
            signature(&said("fn(std::vec::Vec<(i64, i64)>, u8) -> Result<Counter, alloc::string::String> {f}")),
            Some((vec!["Vec<(i64, i64)>".into(), "u8".into()], Some("Result<Counter, String>".into())))
        );
        assert_eq!(signature(&said("fn(i64) {counters::reset}")), Some((vec!["i64".into()], None)));
        assert_eq!(signature(&said("fn() -> Counter {Counter::new}")), Some((vec![], Some("Counter".into()))));
        // A generic function's types are the program's to state.
        assert_eq!(signature(&said("fn(_) -> String {shout::<_>}")), None);
        assert_eq!(by_prelude_names("my::std::vec::Vec<u8>"), "my::std::vec::Vec<u8>");
        // A generic one's parameters its caller settles.
        assert_eq!(generic_parameters(&said("fn(_, i64) -> i64 {twice::<_>}")), vec![1]);
        assert_eq!(generic_parameters(&said("fn(_) -> _ {once::<_, _>}")), vec![1]);
        assert_eq!(generic_parameters(&said("fn(Vec<_>, _) {f::<_, _>}")), vec![1, 2]);
        assert_eq!(generic_parameters(&said("fn(&[_], i64) -> f64 {largest::<_>}")), vec![1]);
        assert_eq!(generic_parameters(&said("fn(impl AsyncFn(i64) -> i64, i64) -> impl Future<Output = i64> {twice::<_>}")), vec![1]);
        assert_eq!(generic_parameters(&said("fn(Vec<i64>, Point_) {f}")), Vec::<usize>::new());
    }

    #[test]
    fn a_function_item_is_written_as_a_contract_lists_it() {
        let typed = (vec!["&str".to_string(), "Vec<f64>".to_string()], Some("Result<Counter, String>".to_string()));
        assert_eq!(function_item("checked_counter", Some(&typed)), r#"(fn checked-counter [&str "Vec<f64>"] "Result<Counter, String>")"#);
        assert_eq!(function_item("shout", None), "(fn shout)");
        let written = source("counters", &["(fn add [f64 f64] f64)".into()], &[("Counter".to_string(), vec!["(method bump)".to_string()])].into_iter().collect());
        let read = parse(&written, Path::new("interfaces/counters.clri")).unwrap();
        assert!(read.functions.contains_key("add") && read.methods["Counter"].contains_key("bump"), "{written}");
    }

    #[test]
    fn a_malformed_interface_says_where() {
        let file = Path::new("i.clri");
        assert_eq!(parse("(fn add)", file).unwrap_err(), "i.clri:1: an interface file is one (interface crate-name ...) form");
        assert_eq!(
            parse("(interface c\n  (fn add [f64] f64 i64))", file).unwrap_err(),
            "i.clri:2: (fn add ...) has more than [params] and a return type"
        );
        assert_eq!(parse("(interface c\n  (method bump))", file).unwrap_err(), "i.clri:2: a method is listed in its (type Name ...)");
        assert_eq!(parse("(interface c\n  (fn add [1]))", file).unwrap_err(), "i.clri:2: a type is a symbol or a string of Rust, not 1");
        assert_eq!(
            parse("(interface c\n  (type Counter\n    (method bump [] i64)))", file).unwrap_err(),
            "i.clri:3: a method is listed by its name alone, as (method bump)"
        );
    }
}
