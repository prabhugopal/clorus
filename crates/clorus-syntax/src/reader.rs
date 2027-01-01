//! The reader: source text to data forms, as Clojure's `LispReader`.
//!
//! Reading is separate from analysis, as in Clojure: macros receive and
//! return these forms, and only the fully expanded form is analyzed into the
//! AST (`Form::to_tokens` feeds the forms to the parser). Every reader macro
//! is resolved here:
//!
//! - `'x` is `(quote x)`, `@x` is `(clojure.core/deref x)`, `#'x` is
//!   `(var x)`, `#(...)` is `(fn* [p1 ...] (...))`.
//! - `` `x `` is expanded into the code that builds `x`, with each symbol
//!   qualified through the [`Resolve`] given to the reader and each `name#`
//!   replaced by one fresh symbol per syntax-quote.
//! - `#?(...)` and `#?@(...)` select the `:clorus` (else `:default`) branch,
//!   `#_` discards a form, `^meta` attaches metadata.

use crate::pos::Pos;
use crate::lexer::{Lexer, Span, Token};
use std::collections::HashMap;

/// A form as read: the data a macro receives and returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Form {
    Nil,
    Bool(bool),
    Long(i64),
    Double(f64),
    /// A BigInt or ratio, as its canonical printed text (`12N`, `1/2`).
    BigNum(String),
    String(String),
    Char(char),
    /// `#"..."`, a regex pattern.
    Regex(String),
    Symbol(String),
    /// A keyword without its leading `:`; `::k` is already resolved.
    Keyword(String),
    /// A list and where it starts in its source.
    List(Vec<Form>, crate::pos::Pos),
    Vector(Vec<Form>),
    Map(Vec<(Form, Form)>),
    Set(Vec<Form>),
    /// A form with reader metadata (`^{:tag T} x`, `^:private x`).
    Meta { meta: Box<Form>, form: Box<Form> },
    /// `#tag form`, for a tag the reader has no data reader for.
    Tagged { tag: String, form: Box<Form> },
}

impl Form {
    /// Where a list is in its source, through any metadata on it;
    /// `Pos::NONE` for any other form.
    pub fn pos(&self) -> Pos {
        match self {
            Form::List(_, pos) => *pos,
            Form::Meta { form, .. } => form.pos(),
            _ => Pos::NONE,
        }
    }

    /// Place every list in `self` that has no position of its own at the
    /// nearest list around it that has one, and at `outer` at the top: the
    /// code a macro makes is where the macro was called, while the forms
    /// of the call it passes through keep their own places.
    pub fn inherit(&mut self, outer: Pos) {
        match self {
            Form::List(items, pos) => {
                *pos = pos.or(outer);
                let here = *pos;
                items.iter_mut().for_each(|item| item.inherit(here));
            }
            Form::Vector(items) | Form::Set(items) => items.iter_mut().for_each(|item| item.inherit(outer)),
            Form::Map(entries) => entries.iter_mut().for_each(|(k, v)| {
                k.inherit(outer);
                v.inherit(outer);
            }),
            Form::Meta { form, .. } | Form::Tagged { form, .. } => form.inherit(outer),
            _ => {}
        }
    }
}

/// What the reader needs from the namespace being read.
pub trait Resolve {
    /// The namespace being read: `::k` and syntax-quoted symbols belong to it.
    fn namespace(&self) -> String;
    /// The namespace an alias names, if it is one.
    fn alias(&self, alias: &str) -> Option<String>;
    /// The fully qualified name an unqualified symbol refers to, as
    /// syntax-quote qualifies it: a var defined in or referred into the
    /// namespace, or a core var. `None` means the namespace's own (as
    /// Clojure qualifies an unknown symbol with the current namespace).
    fn resolve(&self, symbol: &str) -> Option<String>;
}

/// The namespace a file is in, and the aliases and referred names it has
/// made, followed as its forms are read (`ns`, `require`), for resolving
/// `::k` and `alias/x`. Other symbols it does not resolve; a loader that
/// knows the namespaces' vars wraps it.
#[derive(Debug, Clone)]
pub struct FileNamespace {
    state: std::cell::RefCell<NamespaceState>,
}

#[derive(Debug, Clone)]
struct NamespaceState {
    name: String,
    aliases: HashMap<String, String>,
    /// Referred symbol to the namespace it is from.
    refers: HashMap<String, String>,
}

impl Default for FileNamespace {
    fn default() -> Self {
        Self::new("user")
    }
}

impl FileNamespace {
    /// A file read in namespace `name` until an `ns` form says otherwise.
    pub fn new(name: &str) -> Self {
        FileNamespace {
            state: std::cell::RefCell::new(NamespaceState {
                name: name.to_string(),
                aliases: HashMap::new(),
                refers: HashMap::new(),
            }),
        }
    }

    /// Take note of a form just read: `(ns name (:require ...))` enters the
    /// namespace, and its require specs and `(require '[m :as a :refer [x]])`
    /// add aliases and referred names.
    pub fn observe(&self, form: &Form) {
        let Form::List(items, ..) = form else { return };
        let mut state = self.state.borrow_mut();
        // `clojure.core/require` is `require`, as written in code a macro or
        // a tool makes.
        let core = |head: &str, name: &str| head.strip_prefix("clojure.core/").unwrap_or(head) == name;
        match items.as_slice() {
            [Form::Symbol(head), name, clauses @ ..] if core(head, "ns") && matches!(without_meta(name), Form::Symbol(_)) => {
                let Form::Symbol(name) = without_meta(name) else { unreachable!() };
                // An ns form for the namespace it is in keeps what it maps,
                // as Clojure's namespace keeps its mappings; another starts
                // with none.
                let name = crate::parser::canonical_namespace(name);
                if state.name != name {
                    state.name = name;
                    state.aliases.clear();
                    state.refers.clear();
                }
                for clause in clauses {
                    if let Form::List(clause, ..) = clause
                        && matches!(clause.first(), Some(Form::Keyword(k)) if k == "require") {
                            clause[1..].iter().for_each(|spec| state.add_spec(spec));
                        }
                }
            }
            [Form::Symbol(head), specs @ ..] if core(head, "require") => {
                for spec in specs {
                    match spec {
                        Form::List(quoted, ..) if matches!(quoted.first(), Some(Form::Symbol(q)) if q == "quote") => {
                            quoted[1..].iter().for_each(|spec| state.add_spec(spec))
                        }
                        other => state.add_spec(other),
                    }
                }
            }
            _ => {}
        }
    }

    /// Refer `symbol` from `namespace`, as `:refer :all` does for each var.
    pub fn add_alias(&self, alias: &str, namespace: &str) {
        self.state.borrow_mut().aliases.insert(alias.to_string(), namespace.to_string());
    }

    pub fn refer(&self, symbol: &str, namespace: &str) {
        self.state.borrow_mut().refers.insert(symbol.to_string(), namespace.to_string());
    }

    /// `symbol` no longer refers a var of another namespace: a def made it
    /// this namespace's own.
    pub fn unrefer(&self, symbol: &str) {
        self.state.borrow_mut().refers.remove(symbol);
    }

    /// Go back to what `earlier` (a clone of this one) knew.
    pub fn restore(&self, earlier: &FileNamespace) {
        *self.state.borrow_mut() = earlier.state.borrow().clone();
    }

    /// The namespace `symbol` was referred from, if it was.
    pub fn referred(&self, symbol: &str) -> Option<String> {
        self.state.borrow().refers.get(symbol).cloned()
    }
}

impl NamespaceState {
    /// `[module :as alias :refer [names]]`.
    fn add_spec(&mut self, spec: &Form) {
        let Form::Vector(parts) = spec else { return };
        let Some(Form::Symbol(module)) = parts.first() else { return };
        let module = crate::parser::canonical_namespace(module);
        let mut refer = Vec::new();
        let mut rename = Vec::new();
        for pair in parts[1..].windows(2) {
            match pair {
                [Form::Keyword(k), Form::Symbol(alias)] if k == "as" => {
                    self.aliases.insert(alias.clone(), module.clone());
                }
                [Form::Keyword(k), Form::Vector(names)] if k == "refer" => {
                    refer.extend(names.iter().filter_map(|name| match name {
                        Form::Symbol(name) => Some(name.clone()),
                        _ => None,
                    }));
                }
                [Form::Keyword(k), Form::Map(entries)] if k == "rename" => {
                    rename.extend(entries.iter().filter_map(|entry| match entry {
                        (Form::Symbol(source), Form::Symbol(local)) => Some((source.clone(), local.clone())),
                        _ => None,
                    }));
                }
                _ => {}
            }
        }
        let spec = crate::ast::RequireSpec { module: module.clone(), alias: None, refer, refer_all: false, rename };
        for (local, _) in spec.referred_names() {
            self.refers.insert(local.to_string(), module.clone());
        }
    }
}

impl Resolve for FileNamespace {
    fn namespace(&self) -> String {
        self.state.borrow().name.clone()
    }
    fn alias(&self, alias: &str) -> Option<String> {
        self.state.borrow().aliases.get(alias).cloned()
    }
    fn resolve(&self, symbol: &str) -> Option<String> {
        self.referred(symbol).map(|ns| format!("{ns}/{symbol}"))
    }
}

/// The special forms: syntax-quote leaves them unqualified.
pub const SPECIAL_FORMS: &[&str] = &[
    "def", "if", "do", "let*", "loop*", "fn*", "quote", "var", "recur", "throw", "try", "catch",
    "finally", "new", "set!", "letfn*", "case*", "deftype*", "reify*", "import*", "monitor-enter",
    "monitor-exit", "&", ".",
];

/// The platform features `#?` selects, besides `:default`: Clorus is its
/// own platform, as ClojureCLR (`:cljr`) and jank (`:jank`) are.
pub const READER_FEATURES: &[&str] = &["clorus"];

/// What `#?` does where it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadCond {
    /// Select the first branch whose feature is known (source files, and
    /// `read-string` with `{:read-cond :allow}`).
    Allow,
    /// Reject it, as `read-string` does by default.
    Disallow,
}

/// How a reader reads: Clojure code, or edn data (`clojure.edn`), which has
/// no reader macros for code (`` ` `` `@` `#(` `#'` `::k` `#?` `#"..."`).
#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub edn: bool,
    pub read_cond: ReadCond,
    /// The features `#?` selects; `:default` is always selected.
    pub features: Vec<String>,
    /// Whether `#tag form` reads as a tagged form, for the runtime to give
    /// the value its data reader makes (`read-string`, edn). Code has no
    /// data readers, so there a tag is an error, as an unknown one is in
    /// Clojure.
    pub tagged_literals: bool,
}

impl ReadOptions {
    /// How source code is read.
    pub fn code() -> Self {
        ReadOptions {
            edn: false,
            read_cond: ReadCond::Allow,
            features: READER_FEATURES.iter().map(|f| f.to_string()).collect(),
            tagged_literals: false,
        }
    }

    /// How `read-string` reads code as data: `#?` only when its options
    /// allow it, and tagged literals for the runtime's data readers.
    pub fn data() -> Self {
        ReadOptions { read_cond: ReadCond::Disallow, tagged_literals: true, ..ReadOptions::code() }
    }

    /// How `clojure.edn` reads.
    pub fn edn() -> Self {
        ReadOptions { edn: true, read_cond: ReadCond::Disallow, features: Vec::new(), tagged_literals: true }
    }
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions::code()
    }
}

const CORE: &str = "clojure.core";

/// Forms the analyzer knows by their bare name: the special forms. A list headed by one of them qualified
/// with the core namespace (as syntax-quote writes them) is analyzed as the
/// bare form; core functions keep their qualified names, which the compiler
/// resolves to the core definition whatever a local shadows.
const ANALYZED_FORMS: &[&str] = &[
    "ns", "require", "declare", "let", "letfn", "def", "defn", "defn-", "defonce", "defmacro",
    "defrecord", "deftype", "defprotocol", "extend-type", "extend-protocol", "reify", "defmulti",
    "defmethod", "fn", "if", "do", "quote", "use", "loop", "recur", "binding", "try",
    "throw", "set!", "lazy-seq", "macroexpand", "macroexpand-1",
];

/// Whether the analyzer knows `name` as a special form or a built-in macro,
/// which syntax-quote qualifies with the core namespace as Clojure does.
pub fn is_analyzed_form(name: &str) -> bool {
    ANALYZED_FORMS.contains(&name)
}

/// The bare name the analyzer knows a list head by, if it is one of
/// [`ANALYZED_FORMS`] or a starred special form (`fn*` is `fn`).
fn analyzed_head(symbol: &str) -> Option<&str> {
    let name = symbol.strip_prefix("clojure.core/").unwrap_or(symbol);
    let name = match name {
        "fn*" => "fn",
        "let*" => "let",
        "loop*" => "loop",
        "letfn*" => "letfn",
        other => other,
    };
    ANALYZED_FORMS.contains(&name).then_some(name)
}

/// Read every top-level form of `source`.
/// How the reader's errors for input that ends inside a form begin.
pub const EOF_WHILE_READING: &str = "EOF while reading";

/// How the reader's error for a map or set literal with a key twice begins
/// (Clojure's IllegalArgumentException, where its other errors are not).
pub const DUPLICATE_KEY: &str = "Duplicate key: ";

/// Whether `source` ends inside an unfinished form (an open list, vector,
/// map or set, a string, or a reader macro waiting for its form), so a REPL
/// reads another line before evaluating it.
pub fn needs_more_input(source: &str) -> bool {
    let tokens = match Lexer::new(source).tokenize() {
        Ok(tokens) => tokens,
        Err(e) => return e.starts_with(crate::lexer::UNTERMINATED),
    };
    let file = FileNamespace::new("user");
    let mut reader = Reader::new(tokens, &file);
    loop {
        match reader.read_top() {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(e) => return e.starts_with(EOF_WHILE_READING),
        }
    }
}

pub fn read_all(source: &str, resolver: &dyn Resolve) -> Result<Vec<Form>, String> {
    let tokens = Lexer::new(source).tokenize()?;
    let mut reader = Reader::new(tokens, resolver);
    let mut forms = Vec::new();
    while let Some(form) = reader.read_top()? {
        forms.push(form);
    }
    Ok(forms)
}

pub struct Reader<'r> {
    tokens: Vec<Token>,
    position: usize,
    resolver: &'r dyn Resolve,
    /// Nesting depth of unselected reader-conditional branches: forms read
    /// there are discarded, so tags and `::k` in them are not resolved.
    unselected: usize,
    /// Where the last form `read_top` returned starts.
    form_start: Span,
    /// Inside `#(...)`: the `%` parameters seen.
    fn_params: Option<FnParams>,
    options: ReadOptions,
}

#[derive(Default)]
struct FnParams {
    max: usize,
    rest: bool,
    names: HashMap<usize, String>,
    rest_name: Option<String>,
}

impl<'r> Reader<'r> {
    pub fn new(tokens: Vec<Token>, resolver: &'r dyn Resolve) -> Self {
        Reader::with_options(tokens, resolver, ReadOptions::code())
    }

    pub fn with_options(tokens: Vec<Token>, resolver: &'r dyn Resolve, options: ReadOptions) -> Self {
        Reader { tokens, position: 0, resolver, unselected: 0, form_start: Span::dummy(), fn_params: None, options }
    }

    /// Where the last form `read_top` returned starts in the source.
    pub fn form_start(&self) -> Span {
        self.form_start
    }

    /// Where the last form `read_top` returned ends in the source: the
    /// character after its last token.
    pub fn form_end(&self) -> usize {
        self.position.checked_sub(1).and_then(|i| self.tokens.get(i)).map_or(0, |t| t.span().end)
    }

    /// Where the reader is: the next token, or where the input ends, as
    /// Clojure's reader places an EOF error (the last token when the end
    /// has no position). After a failed read, where the error is.
    pub fn location(&self) -> Span {
        let real = |t: &&Token| !matches!(t, Token::Eof(_));
        let placed = |t: &&Token| t.span().line > 0;
        self.tokens
            .get(self.position)
            .or_else(|| self.tokens.last())
            .filter(placed)
            .or_else(|| self.tokens[..self.position.min(self.tokens.len())].iter().rev().find(real))
            .map_or(Span::dummy(), Token::span)
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position).filter(|t| !matches!(t, Token::Eof(_)))
    }

    fn next(&mut self) -> Result<Token, String> {
        let token = self.peek().cloned().ok_or(EOF_WHILE_READING)?;
        self.position += 1;
        Ok(token)
    }

    /// The next top-level form, or `None` at the end of input.
    pub fn read_top(&mut self) -> Result<Option<Form>, String> {
        loop {
            let Some(next) = self.peek() else {
                return Ok(None);
            };
            self.form_start = next.span();
            match self.read_one()? {
                Read::Form(form) => return Ok(Some(form)),
                Read::Nothing => continue,
                Read::Splice(_) => return Err("Reader conditional splicing not allowed at the top level".into()),
            }
        }
    }

    /// The next form; a discarded one or an empty conditional reads the one after it.
    fn read(&mut self) -> Result<Form, String> {
        loop {
            match self.read_one()? {
                Read::Form(form) => return Ok(form),
                Read::Nothing => continue,
                Read::Splice(_) => return Err("Reader conditional splicing is only allowed inside a collection".into()),
            }
        }
    }

    /// The forms up to the closing delimiter, splicing `#?@`.
    fn read_until(&mut self, close: fn(&Token) -> bool, what: &str) -> Result<Vec<Form>, String> {
        let mut forms = Vec::new();
        loop {
            match self.peek() {
                None => return Err(format!("{EOF_WHILE_READING} {what}")),
                Some(t) if close(t) => {
                    self.position += 1;
                    return Ok(forms);
                }
                _ => match self.read_one()? {
                    Read::Form(form) => forms.push(form),
                    Read::Nothing => {}
                    Read::Splice(items) => forms.extend(items),
                },
            }
        }
    }

    fn read_one(&mut self) -> Result<Read, String> {
        let token = self.next()?;
        if self.options.edn
            && let Some(error) = not_edn(&token) {
                return Err(error);
            }
        let form = match token {
            Token::Nil(_) => Form::Nil,
            Token::Bool(b, _) => Form::Bool(b),
            Token::Long(n, _) => Form::Long(n),
            Token::Double(d, _) => Form::Double(d),
            Token::BigNum(text, _) => Form::BigNum(text),
            Token::String(s, _) => Form::String(s),
            Token::Char(c, _) => Form::Char(c),
            Token::Regex(s, _) => Form::Regex(s),
            Token::Symbol(s, _) => self.symbol(s)?,
            Token::Keyword(k, _) => Form::Keyword(self.keyword(&k)?),
            Token::LParen(at) => Form::List(self.read_until(|t| matches!(t, Token::RParen(_)), "a list")?, at.into()),
            Token::LBracket(_) => Form::Vector(self.read_until(|t| matches!(t, Token::RBracket(_)), "a vector")?),
            Token::HashSetStart(_) => {
                let items = self.read_until(|t| matches!(t, Token::RBrace(_)), "a set")?;
                check_distinct(items.iter())?;
                Form::Set(items)
            }
            Token::LBrace(_) => {
                let items = self.read_until(|t| matches!(t, Token::RBrace(_)), "a map")?;
                if items.len() % 2 != 0 {
                    return Err("Map literal must contain an even number of forms".into());
                }
                check_distinct(items.iter().step_by(2))?;
                let mut entries = Vec::with_capacity(items.len() / 2);
                let mut items = items.into_iter();
                while let (Some(k), Some(v)) = (items.next(), items.next()) {
                    entries.push((k, v));
                }
                Form::Map(entries)
            }
            Token::RParen(_) | Token::RBracket(_) | Token::RBrace(_) => {
                return Err(format!("Unmatched delimiter: {}", delimiter(&token)))
            }
            // edn has no quote: `'x` is the symbol named 'x, as Clojure's
            // EdnReader reads it.
            Token::Quote(_) if self.options.edn => match self.read()? {
                Form::Symbol(name) => Form::Symbol(format!("'{name}")),
                _ => return Err("Invalid leading character: '".into()),
            },
            Token::Quote(at) => Form::List(vec![sym("quote"), self.read()?], at.into()),
            Token::Deref(at) => Form::List(vec![sym(&format!("{CORE}/deref")), self.read()?], at.into()),
            Token::VarQuote(at) => Form::List(vec![sym("var"), self.read()?], at.into()),
            Token::Unquote(_) => list(vec![sym(&format!("{CORE}/unquote")), self.read()?]),
            Token::UnquoteSplicing(_) => list(vec![sym(&format!("{CORE}/unquote-splicing")), self.read()?]),
            Token::SyntaxQuote(_) => {
                let form = self.read()?;
                let mut gensyms = HashMap::new();
                self.syntax_quote(&form, &mut gensyms)?
            }
            Token::Meta(at) => {
                let at: Pos = at.into();
                let meta = match self.read()? {
                    Form::Keyword(k) => Form::Map(vec![(Form::Keyword(k), Form::Bool(true))]),
                    tag @ (Form::Symbol(_) | Form::String(_)) => Form::Map(vec![(Form::Keyword("tag".into()), tag)]),
                    map @ Form::Map(_) => map,
                    _ => return Err("Metadata must be Symbol, Keyword, String or Map".into()),
                };
                // A list with metadata is where its `^` is, as Clojure's
                // reader places it (its :line and :column).
                let placed = |form: Box<Form>| match *form {
                    Form::List(items, _) if at.is_known() => Box::new(Form::List(items, at)),
                    form => Box::new(form),
                };
                match self.read()? {
                    Form::Meta { meta: inner, form } => Form::Meta { meta: Box::new(merge_meta(meta, *inner)), form: placed(form) },
                    form => Form::Meta { meta: Box::new(meta), form: placed(Box::new(form)) },
                }
            }
            Token::ShorthandFnStart(at) => self.shorthand_fn(at.into())?,
            Token::ReaderDiscard(_) => {
                self.unselected += 1;
                let discarded = self.read();
                self.unselected -= 1;
                discarded?;
                return Ok(Read::Nothing);
            }
            Token::ReaderCond(_) => return self.conditional(false),
            Token::ReaderCondSplice(_) => return self.conditional(true),
            Token::NamespacedMap(prefix, _) => {
                let form = self.read()?;
                if self.unselected > 0 {
                    Form::Nil
                } else {
                    let Form::Map(entries) = form else {
                        return Err("Namespaced map must specify a map".into());
                    };
                    let namespace = self.map_namespace(&prefix)?;
                    let entries: Vec<(Form, Form)> =
                        entries.into_iter().map(|(k, v)| (qualify_key(k, &namespace), v)).collect();
                    check_distinct(entries.iter().map(|(k, _)| k))?;
                    Form::Map(entries)
                }
            }
            Token::Tag(tag, _) => {
                let form = self.read()?;
                if self.unselected > 0 {
                    Form::Nil
                } else if self.options.tagged_literals || crate::data_readers::DEFAULT_TAGS.contains(&tag.as_str()) {
                    Form::Tagged { tag, form: Box::new(form) }
                } else {
                    return Err(format!("No reader function for tag {tag}"));
                }
            }
            Token::Eof(_) => return Err(EOF_WHILE_READING.into()),
        };
        Ok(Read::Form(form))
    }

    fn symbol(&mut self, s: String) -> Result<Form, String> {
        if let Some(params) = self.fn_params.as_mut()
            && let Some(index) = shorthand_param(&s) {
                let name = match index {
                    ShorthandParam::Rest => {
                        params.rest = true;
                        params.rest_name.get_or_insert_with(|| fresh_param("rest")).clone()
                    }
                    ShorthandParam::Index(n) => {
                        params.max = params.max.max(n);
                        params.names.entry(n).or_insert_with(|| fresh_param(&format!("p{n}"))).clone()
                    }
                };
                return Ok(Form::Symbol(name));
            }
        Ok(Form::Symbol(crate::parser::canonical_symbol(&s)))
    }

    /// The namespace of `#:ns{...}` (`ns`), `#::{...}` (the current one) or
    /// `#::alias{...}` (the one `alias` names), from the prefix the lexer
    /// read.
    fn map_namespace(&self, prefix: &str) -> Result<String, String> {
        let Some(auto) = prefix.strip_prefix(':') else {
            return Ok(prefix.to_string());
        };
        if self.options.edn {
            return Err(format!("Invalid token: #::{auto}"));
        }
        if auto.is_empty() {
            return Ok(self.resolver.namespace());
        }
        self.resolver.alias(auto).ok_or_else(|| format!("Unknown auto-resolved namespace alias: {auto}"))
    }

    fn keyword(&self, text: &str) -> Result<String, String> {
        let Some(auto) = text.strip_prefix(':') else {
            return Ok(text.to_string());
        };
        if self.options.edn {
            return Err(format!("Invalid token: ::{auto}"));
        }
        if self.unselected > 0 {
            return Ok(auto.to_string());
        }
        match auto.split_once('/') {
            None => Ok(format!("{}/{}", self.resolver.namespace(), auto)),
            Some((alias, name)) => match self.resolver.alias(alias) {
                Some(ns) => Ok(format!("{ns}/{name}")),
                None => Err(format!("Invalid token: ::{auto} (no namespace alias {alias})")),
            },
        }
    }

    /// `#(...)`: `(fn* [p1 p2 & rest] (...))`, `%` being `%1`.
    fn shorthand_fn(&mut self, at: Pos) -> Result<Form, String> {
        if self.fn_params.is_some() {
            return Err("Nested #()s are not allowed".into());
        }
        self.fn_params = Some(FnParams::default());
        let body = self.read_until(|t| matches!(t, Token::RParen(_)), "#()");
        let params = self.fn_params.take().expect("set above");
        let body = body?;
        let mut vector: Vec<Form> = (1..=params.max)
            .map(|n| Form::Symbol(params.names.get(&n).cloned().unwrap_or_else(|| fresh_param(&format!("p{n}")))))
            .collect();
        if params.rest {
            vector.push(sym("&"));
            vector.push(Form::Symbol(params.rest_name.expect("rest seen")));
        }
        Ok(Form::List(vec![sym("fn*"), Form::Vector(vector), Form::List(body, at)], at))
    }

    fn conditional(&mut self, splice: bool) -> Result<Read, String> {
        if self.options.read_cond == ReadCond::Disallow {
            return Err("Conditional read not allowed".into());
        }
        if !matches!(self.next()?, Token::LParen(_)) {
            return Err("read-cond body must be a list".into());
        }
        let mut chosen = None;
        loop {
            match self.next()? {
                Token::RParen(_) => break,
                Token::Keyword(feature, _) => {
                    let take = chosen.is_none() && (feature == "default" || self.options.features.contains(&feature));
                    if matches!(self.peek(), Some(Token::RParen(_)) | None) {
                        return Err("read-cond requires an even number of forms".into());
                    }
                    if take && self.unselected == 0 {
                        chosen = Some(self.read()?);
                    } else {
                        self.unselected += 1;
                        let skipped = self.read();
                        self.unselected -= 1;
                        skipped?;
                    }
                }
                _ => return Err("Feature should be a keyword in a reader conditional".into()),
            }
        }
        Ok(match chosen {
            None => Read::Nothing,
            Some(form) if !splice => Read::Form(form),
            Some(Form::List(items, ..) | Form::Vector(items)) => Read::Splice(items),
            Some(_) => return Err("Spliced form list in read-cond-splicing must implement java.util.List".into()),
        })
    }

    /// The code that builds `form`, as Clojure's `SyntaxQuoteReader`.
    fn syntax_quote(&self, form: &Form, gensyms: &mut HashMap<String, String>) -> Result<Form, String> {
        Ok(match form {
            Form::Symbol(s) => quote(Form::Symbol(self.qualify(s, gensyms))),
            Form::List(items, ..) if is_call(items, "unquote") => items[1].clone(),
            Form::List(items, ..) if is_call(items, "unquote-splicing") => {
                return Err("splice not in list".into());
            }
            Form::List(items, ..) if items.is_empty() => list(vec![core("list")]),
            Form::List(items, ..) => list(vec![core("seq"), self.concat(items, gensyms)?]),
            Form::Vector(items) => {
                list(vec![core("apply"), core("vector"), list(vec![core("seq"), self.concat(items, gensyms)?])])
            }
            Form::Set(items) => {
                list(vec![core("apply"), core("hash-set"), list(vec![core("seq"), self.concat(items, gensyms)?])])
            }
            Form::Map(entries) => {
                let flat: Vec<Form> = entries.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect();
                list(vec![core("apply"), core("hash-map"), list(vec![core("seq"), self.concat(&flat, gensyms)?])])
            }
            Form::Meta { meta, form } => list(vec![
                core("with-meta"),
                self.syntax_quote(form, gensyms)?,
                self.syntax_quote(meta, gensyms)?,
            ]),
            Form::Tagged { .. } => quote(form.clone()),
            // Self-evaluating forms.
            Form::Nil
            | Form::Bool(_)
            | Form::Long(_)
            | Form::Double(_)
            | Form::BigNum(_)
            | Form::String(_)
            | Form::Char(_)
            | Form::Regex(_)
            | Form::Keyword(_) => form.clone(),
        })
    }

    fn concat(&self, items: &[Form], gensyms: &mut HashMap<String, String>) -> Result<Form, String> {
        let mut parts = vec![core("concat")];
        for item in items {
            parts.push(match item {
                Form::List(inner, ..) if is_call(inner, "unquote") => list(vec![core("list"), inner[1].clone()]),
                Form::List(inner, ..) if is_call(inner, "unquote-splicing") => inner[1].clone(),
                other => list(vec![core("list"), self.syntax_quote(other, gensyms)?]),
            });
        }
        Ok(list(parts))
    }

    /// A syntax-quoted symbol: `name#` one fresh symbol per syntax-quote, a
    /// special form or `Class.` as is, `alias/x` through the alias, a class
    /// (`Exception`) as is, since a class belongs to no namespace, and any
    /// other symbol as the resolver qualifies it.
    fn qualify(&self, s: &str, gensyms: &mut HashMap<String, String>) -> String {
        if let Some(base) = s.strip_suffix('#')
            && !base.is_empty() && !s.contains('/') {
                return gensyms.entry(s.to_string()).or_insert_with(|| fresh(base)).clone();
            }
        if SPECIAL_FORMS.contains(&s) || s.ends_with('.') || s.starts_with('.') {
            return s.to_string();
        }
        match s.split_once('/') {
            Some((ns, name)) if !ns.is_empty() && !name.is_empty() => match self.resolver.alias(ns) {
                Some(full) => format!("{full}/{name}"),
                None => s.to_string(),
            },
            _ if s.contains('.') => s.to_string(),
            _ => self
                .resolver
                .resolve(s)
                .or_else(|| match crate::classes::resolve_in(&self.resolver.namespace(), s)? {
                    crate::classes::Resolved::Host(class) => Some(class.name.to_string()),
                    crate::classes::Resolved::Type(qualified) => Some(qualified),
                })
                .unwrap_or_else(|| format!("{}/{s}", self.resolver.namespace())),
        }
    }
}

enum Read {
    Form(Form),
    /// Nothing: a discarded form or a conditional with no branch for us.
    Nothing,
    /// The elements a `#?@` splices into the enclosing collection.
    Splice(Vec<Form>),
}

enum ShorthandParam {
    Index(usize),
    Rest,
}

fn shorthand_param(s: &str) -> Option<ShorthandParam> {
    match s {
        "%" => Some(ShorthandParam::Index(1)),
        "%&" => Some(ShorthandParam::Rest),
        _ => s.strip_prefix('%')?.parse().ok().filter(|n| *n > 0).map(ShorthandParam::Index),
    }
}

fn is_call(items: &[Form], name: &str) -> bool {
    items.len() == 2
        && matches!(&items[0], Form::Symbol(s) if s == name || s.strip_prefix(CORE).and_then(|r| r.strip_prefix('/')) == Some(name))
}

/// `^outer ^inner form`'s metadata, as Clojure's reader makes it: the
/// inner map with the outer's entries assoc'ed in (the outer's values win,
/// a new key goes last).
fn merge_meta(outer: Form, inner: Form) -> Form {
    match (outer, inner) {
        (Form::Map(a), Form::Map(mut b)) => {
            for (k, v) in a {
                match b.iter_mut().find(|(existing, _)| *existing == k) {
                    Some(entry) => entry.1 = v,
                    None => b.push((k, v)),
                }
            }
            Form::Map(b)
        }
        (outer, _) => outer,
    }
}

fn delimiter(token: &Token) -> &'static str {
    match token {
        Token::RParen(_) => ")",
        Token::RBracket(_) => "]",
        _ => "}",
    }
}

fn sym(s: &str) -> Form {
    Form::Symbol(s.to_string())
}

fn core(name: &str) -> Form {
    Form::Symbol(format!("{CORE}/{name}"))
}

/// A list the reader makes (syntax-quote's), which has no place in the source.
fn list(items: Vec<Form>) -> Form {
    Form::List(items, Pos::NONE)
}

fn quote(form: Form) -> Form {
    list(vec![sym("quote"), form])
}

/// A fresh symbol name, as Clojure's `name__123__auto__`.
/// A key of `#:ns{...}` in namespace `ns`, as Clojure's reader makes it: a
/// keyword or symbol without a namespace gets `ns`, one in the namespace
/// `_` gets none, and any other key is left as it is.
fn qualify_key(key: Form, ns: &str) -> Form {
    let qualify = |name: String| match name.strip_prefix("_/") {
        Some(bare) => bare.to_string(),
        None if !name.contains('/') || name == "/" => format!("{ns}/{name}"),
        None => name,
    };
    match key {
        Form::Keyword(name) => Form::Keyword(qualify(name)),
        Form::Symbol(name) => Form::Symbol(qualify(name)),
        other => other,
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The number the next syntax-quote gensym (`x#`) will have.
pub fn next_gensym_id() -> u64 {
    NEXT_ID.load(std::sync::atomic::Ordering::Relaxed)
}

/// Make the next syntax-quote gensym number at least `id`, as reading
/// what a cached load skipped would have: code read later then gets the
/// names it got after reading it, so it compiles to the same code. Never
/// goes back, so no name is made twice.
pub fn skip_gensym_ids_to(id: u64) {
    NEXT_ID.fetch_max(id, std::sync::atomic::Ordering::Relaxed);
}

/// A syntax-quote gensym, `x#`: `x__12__auto__`, as Clojure's.
fn fresh(base: &str) -> String {
    format!("{base}__{}__auto__", next_id())
}

/// A `#()` parameter: `p1__12#` or `rest__13#`, as Clojure's reader names
/// them.
fn fresh_param(base: &str) -> String {
    format!("{base}__{}#", next_id())
}

impl Form {
    /// The tokens the parser analyzes this form from.
    pub fn to_tokens(&self, out: &mut Vec<Token>) {
        self.tokens(out, false)
    }

    /// The tokens of `self`; as `data` (inside a quote) lists are written
    /// as they are, with no head read as a special form.
    fn tokens(&self, out: &mut Vec<Token>, data: bool) {
        let s = Span::dummy();
        match self {
            Form::Nil => out.push(Token::Nil(s)),
            Form::Bool(b) => out.push(Token::Bool(*b, s)),
            Form::Long(n) => out.push(Token::Long(*n, s)),
            Form::Double(d) => out.push(Token::Double(*d, s)),
            Form::BigNum(text) => out.push(Token::BigNum(text.clone(), s)),
            Form::String(v) => out.push(Token::String(v.clone(), s)),
            Form::Char(c) => out.push(Token::Char(*c, s)),
            Form::Regex(v) => out.push(Token::Regex(v.clone(), s)),
            Form::Symbol(v) => out.push(Token::Symbol(v.clone(), s)),
            Form::Keyword(v) => out.push(Token::Keyword(v.clone(), s)),
            Form::List(items, pos) => match items.as_slice() {
                _ if data => {
                    out.push(Token::LParen((*pos).into()));
                    items.iter().for_each(|f| f.tokens(out, true));
                    out.push(Token::RParen(s));
                }
                // A quoted form is data, whatever its lists begin with.
                [Form::Symbol(head), target] if analyzed_head(head) == Some("quote") => {
                    out.push(Token::LParen((*pos).into()));
                    out.push(Token::Symbol("quote".to_string(), s));
                    target.tokens(out, true);
                    out.push(Token::RParen(s));
                }
                // The reader's long forms, as the parser reads their short ones.
                [Form::Symbol(head), target] if head == "var" => {
                    out.push(Token::VarQuote(s));
                    target.tokens(out, data);
                }
                [Form::Symbol(head), target] if head == "clojure.core/deref" => {
                    out.push(Token::Deref(s));
                    target.tokens(out, data);
                }
                [Form::Symbol(head), rest @ ..] => {
                    out.push(Token::LParen((*pos).into()));
                    let head = analyzed_head(head).unwrap_or(head);
                    out.push(Token::Symbol(head.to_string(), s));
                    rest.iter().for_each(|f| f.tokens(out, data));
                    out.push(Token::RParen(s));
                }
                _ => {
                    out.push(Token::LParen((*pos).into()));
                    items.iter().for_each(|f| f.tokens(out, data));
                    out.push(Token::RParen(s));
                }
            },
            Form::Vector(items) => {
                out.push(Token::LBracket(s));
                items.iter().for_each(|f| f.tokens(out, data));
                out.push(Token::RBracket(s));
            }
            Form::Set(items) => {
                out.push(Token::HashSetStart(s));
                items.iter().for_each(|f| f.tokens(out, data));
                out.push(Token::RBrace(s));
            }
            Form::Map(entries) => {
                out.push(Token::LBrace(s));
                for (k, v) in entries {
                    k.tokens(out, data);
                    v.tokens(out, data);
                }
                out.push(Token::RBrace(s));
            }
            Form::Meta { meta, form } => {
                out.push(Token::Meta(s));
                match meta.as_ref() {
                    // The analyzer reads a tag symbol as data, as `^T` gives it
                    // (in quoted data, where all is data, it is as it is).
                    Form::Map(entries) => {
                        out.push(Token::LBrace(s));
                        for (k, v) in entries {
                            k.tokens(out, data);
                            match (k, v) {
                                (Form::Keyword(key), Form::Symbol(_)) if key == "tag" && !data => {
                                    quote(v.clone()).tokens(out, data)
                                }
                                _ => v.tokens(out, data),
                            }
                        }
                        out.push(Token::RBrace(s));
                    }
                    other => other.tokens(out, data),
                }
                form.tokens(out, data);
            }
            Form::Tagged { tag, form } => {
                out.push(Token::Tag(tag.clone(), s));
                form.tokens(out, data);
            }
        }
    }
}

/// A form printed as the reader reads it.
/// Why edn has no `token`, as Clojure's EdnReader says it, or None when
/// edn reads it.
fn not_edn(token: &Token) -> Option<String> {
    let message = match token {
        Token::SyntaxQuote(_) => "Invalid leading character: `",
        Token::Deref(_) => "Invalid leading character: @",
        Token::Unquote(_) | Token::UnquoteSplicing(_) => "Invalid leading character: ~",
        Token::ShorthandFnStart(_) => "No dispatch macro for: (",
        Token::VarQuote(_) => "No dispatch macro for: '",
        Token::ReaderCond(_) | Token::ReaderCondSplice(_) => "No dispatch macro for: ?",
        Token::Regex(..) => "No dispatch macro for: \"",
        _ => return None,
    };
    Some(message.to_string())
}

/// An error for the first key of `keys` that equals one before it, as a
/// map or set literal may not have.
fn check_distinct<'f>(keys: impl Iterator<Item = &'f Form>) -> Result<(), String> {
    let mut seen: Vec<&Form> = Vec::new();
    for key in keys {
        if seen.iter().any(|earlier| same_value(earlier, key)) {
            return Err(format!("{DUPLICATE_KEY}{key}"));
        }
        seen.push(key);
    }
    Ok(())
}

/// Whether two forms read as equal values (Clojure's `=`): their places
/// and metadata aside, and a list equal to a vector of the same items.
fn same_value(a: &Form, b: &Form) -> bool {
    let (a, b) = (without_meta(a), without_meta(b));
    let all = |x: &[Form], y: &[Form]| x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_value(x, y));
    let unordered = |x: &[Form], y: &[Form]| x.len() == y.len() && x.iter().all(|x| y.iter().any(|y| same_value(x, y)));
    match (a, b) {
        (Form::List(x, _) | Form::Vector(x), Form::List(y, _) | Form::Vector(y)) => all(x, y),
        (Form::Set(x), Form::Set(y)) => unordered(x, y),
        (Form::Map(x), Form::Map(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| same_value(k, k2) && same_value(v, v2)))
        }
        (Form::Double(x), Form::Double(y)) => x == y,
        (Form::Tagged { tag: t, form: f }, Form::Tagged { tag: t2, form: f2 }) => t == t2 && same_value(f, f2),
        (Form::Meta { .. }, _) | (_, Form::Meta { .. }) => unreachable!("metadata is unwrapped"),
        _ => a == b,
    }
}

/// `form` without the metadata around it.
pub fn without_meta(mut form: &Form) -> &Form {
    while let Form::Meta { form: inner, .. } = form {
        form = inner;
    }
    form
}

impl std::fmt::Display for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn join(f: &mut std::fmt::Formatter<'_>, items: &[Form]) -> std::fmt::Result {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    f.write_str(" ")?;
                }
                write!(f, "{item}")?;
            }
            Ok(())
        }
        match self {
            Form::Nil => f.write_str("nil"),
            Form::Bool(b) => write!(f, "{b}"),
            Form::Long(n) => write!(f, "{n}"),
            Form::Double(d) => write!(f, "{d:?}"),
            Form::BigNum(text) => write!(f, "{text}"),
            Form::String(s) => {
                f.write_str("\"")?;
                for c in s.chars() {
                    match c {
                        '"' => f.write_str("\\\"")?,
                        '\\' => f.write_str("\\\\")?,
                        '\n' => f.write_str("\\n")?,
                        '\t' => f.write_str("\\t")?,
                        '\r' => f.write_str("\\r")?,
                        '\u{8}' => f.write_str("\\b")?,
                        '\u{c}' => f.write_str("\\f")?,
                        c => write!(f, "{c}")?,
                    }
                }
                f.write_str("\"")
            }
            Form::Char(c) => match c {
                '\n' => f.write_str("\\newline"),
                ' ' => f.write_str("\\space"),
                '\t' => f.write_str("\\tab"),
                '\r' => f.write_str("\\return"),
                '\u{8}' => f.write_str("\\backspace"),
                '\u{c}' => f.write_str("\\formfeed"),
                c => write!(f, "\\{c}"),
            },
            Form::Regex(s) => write!(f, "#\"{s}\""),
            Form::Symbol(s) => f.write_str(s),
            Form::Keyword(k) => write!(f, ":{k}"),
            Form::List(items, ..) => {
                f.write_str("(")?;
                join(f, items)?;
                f.write_str(")")
            }
            Form::Vector(items) => {
                f.write_str("[")?;
                join(f, items)?;
                f.write_str("]")
            }
            Form::Set(items) => {
                f.write_str("#{")?;
                join(f, items)?;
                f.write_str("}")
            }
            Form::Map(entries) => {
                f.write_str("{")?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{k} {v}")?;
                }
                f.write_str("}")
            }
            Form::Meta { meta, form } => write!(f, "^{meta} {form}"),
            Form::Tagged { tag, form } => write!(f, "#{tag} {form}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ns;
    impl Resolve for Ns {
        fn namespace(&self) -> String {
            "my.ns".to_string()
        }
        fn alias(&self, alias: &str) -> Option<String> {
            (alias == "str").then(|| "clojure.string".to_string())
        }
        fn resolve(&self, symbol: &str) -> Option<String> {
            matches!(symbol, "map" | "inc" | "+").then(|| format!("{CORE}/{symbol}"))
        }
    }

    #[test]
    fn a_require_notes_its_refers_whether_or_not_its_head_is_qualified() {
        let file = FileNamespace::new("user");
        for source in ["(require '[a.b :refer [x]])", "(clojure.core/require '[c.d :as cd :refer [y]])"] {
            let form = read_all(source, &Ns).unwrap().remove(0);
            file.observe(&form);
        }
        assert_eq!(file.referred("x").as_deref(), Some("a.b"));
        assert_eq!(file.referred("y").as_deref(), Some("c.d"));
        // A renamed var is referred by its new name only, as Clojure's.
        file.observe(&read_all("(require '[e.f :refer [z w] :rename {z zz}])", &Ns).unwrap().remove(0));
        assert_eq!(file.referred("zz").as_deref(), Some("e.f"));
        assert_eq!(file.referred("w").as_deref(), Some("e.f"));
        assert_eq!(file.referred("z"), None);
    }

    #[test]
    fn an_ns_form_for_the_namespace_it_is_in_keeps_its_refers() {
        let file = FileNamespace::new("user");
        let observe = |source: &str| file.observe(&read_all(source, &Ns).unwrap().remove(0));
        observe("(ns a (:require [b :as bb :refer [x]]))");
        observe("(ns a)");
        assert_eq!(file.referred("x").as_deref(), Some("b"));
        observe("(ns c)");
        assert_eq!(file.referred("x"), None);
    }

    /// The keys of the map `src` reads as, as written.
    fn map_keys(src: &str) -> Result<Vec<String>, String> {
        match read_all(src, &Ns)?.as_slice() {
            [Form::Map(entries)] => Ok(entries.iter().map(|(k, _)| k.to_string()).collect()),
            other => panic!("not one map: {other:?}"),
        }
    }

    #[test]
    fn namespaced_maps_qualify_their_keys_as_clojures() {
        assert_eq!(map_keys("#:a{:b 1 :_/c 2 :x/d 3 e 4}").unwrap(), [":a/b", ":c", ":x/d", "a/e"]);
        assert_eq!(map_keys("#::{:b 1}").unwrap(), [":my.ns/b"]);
        assert_eq!(map_keys("#::str{:b 1}").unwrap(), [":clojure.string/b"]);
        assert_eq!(map_keys("#:a {:b 1}").unwrap(), [":a/b"]);
        assert_eq!(map_keys("#:a{\"s\" 1 2 3}").unwrap(), ["\"s\"", "2"]);
    }

    #[test]
    fn bad_namespaced_maps_are_errors() {
        assert_eq!(map_keys("#::nope{:b 1}").unwrap_err(), "Unknown auto-resolved namespace alias: nope");
        assert_eq!(read_all("#:a[1 2]", &Ns).unwrap_err(), "Namespaced map must specify a map");
        assert!(map_keys("#:a{:b 1 :a/b 2}").unwrap_err().starts_with(DUPLICATE_KEY));
        // In a branch a reader conditional does not select, nothing is resolved.
        assert!(read_all("#?(:nope #::nope{:b 1} :default 1)", &Ns).is_ok());
    }

    fn read(src: &str) -> Vec<Form> {
        read_all(src, &Ns).unwrap()
    }

    fn print(form: &Form) -> String {
        form.to_string()
    }

    fn one(src: &str) -> String {
        let forms = read(src);
        assert_eq!(forms.len(), 1, "{src}");
        print(&forms[0])
    }

    #[test]
    fn reads_data_and_reader_macros() {
        assert_eq!(one("(a [1 2.5] {:k \"s\"} #{\\c} nil true)"), "(a [1 2.5] {:k \"s\"} #{\\c} nil true)");
        assert_eq!(one("'x"), "(quote x)");
        assert_eq!(one("@a"), "(clojure.core/deref a)");
        assert_eq!(one("#'f"), "(var f)");
        assert_eq!(one("::k"), ":my.ns/k");
        assert_eq!(one("::str/k"), ":clojure.string/k");
        assert_eq!(one("^:private x"), "^{:private true} x");
        // Stacked: the inner map with the outer's entries assoc'ed in, as
        // Clojure's reader gives {:dynamic true, :tag String}.
        assert_eq!(one("^String ^:dynamic x"), "^{:dynamic true :tag String} x");
        assert_eq!(one("^{:tag A} ^{:tag B :private true} x"), "^{:tag A :private true} x");
        assert_eq!(one("^\"T\" x"), "^{:tag \"T\"} x");
        assert_eq!(one("#\"a.b\""), "#\"a.b\"");
        assert_eq!(one("clojure.string/join"), "clojure.string/join");
        assert_eq!(one("clorus.string/join"), "clojure.string/join");
    }

    #[test]
    fn discards_and_selects() {
        assert_eq!(read("#_ (a) b").len(), 1);
        assert_eq!(one("[1 #_2 3]"), "[1 3]");
        assert_eq!(one("#?(:clj 1 :clorus 2 :default 3)"), "2");
        assert_eq!(one("#?(:clj 1 :default 3)"), "3");
        assert_eq!(one("[0 #?@(:clorus [1 2]) 3]"), "[0 1 2 3]");
        assert_eq!(one("[#?(:clj 1) 2]"), "[2]");
        assert!(read_all("#?@(:clorus [1])", &Ns).is_err());
    }

    #[test]
    fn shorthand_fn_reads_as_fn_star() {
        let text = one("#(+ % %2 %&)");
        assert!(text.starts_with("(fn* [p1__"), "{text}");
        assert!(text.contains(" & rest__"), "{text}");
        let text = one("#(m)");
        assert!(text.starts_with("(fn* [] (m))"), "{text}");
        assert!(read_all("#(#(%))", &Ns).is_err());
    }

    #[test]
    fn syntax_quote_keeps_class_names() {
        assert_eq!(one("`Exception"), "(quote Exception)");
    }

    #[test]
    fn syntax_quote_builds_its_form() {
        assert_eq!(
            one("`(map inc ~xs ~@ys :k)"),
            "(clojure.core/seq (clojure.core/concat (clojure.core/list (quote clojure.core/map)) \
             (clojure.core/list (quote clojure.core/inc)) (clojure.core/list xs) ys (clojure.core/list :k)))"
        );
        assert_eq!(one("`helper"), "(quote my.ns/helper)");
        assert_eq!(one("`str/join"), "(quote clojure.string/join)");
        assert!(one("`(if a b)").contains("(quote if)"));
        assert_eq!(one("`()"), "(clojure.core/list)");
        let text = one("`[a# a# b#]");
        let syms: Vec<&str> = text.matches("__auto__").collect();
        assert_eq!(syms.len(), 3);
        assert!(text.starts_with("(clojure.core/apply clojure.core/vector"), "{text}");
        assert!(read_all("`~@x", &Ns).is_err());
    }

    #[test]
    fn tokens_round_trip_through_the_parser() {
        let forms = read("(defn f [x] (let [y (* x 2)] {:y y}))");
        let mut tokens = Vec::new();
        forms[0].to_tokens(&mut tokens);
        tokens.push(Token::Eof(Span::dummy()));
        let from_forms = crate::Parser::new(tokens).parse().unwrap();
        let direct = crate::parse_str("(defn f [x] (let [y (* x 2)] {:y y}))").unwrap();
        assert_eq!(from_forms, direct);
    }

    #[test]
    fn needs_more_input_only_inside_an_unfinished_form() {
        use super::needs_more_input;
        for unfinished in ["(+ 1", "[1 2", "{:a", "#{1", "\"abc", "(f \"x)", "'", "@", "(let [x 1]\n  (inc x)"] {
            assert!(needs_more_input(unfinished), "{unfinished:?} is unfinished");
        }
        for whole in ["", "1", "(+ 1 2)", "(f) (g", "; comment", ")", "(f))"] {
            let expected = whole == "(f) (g";
            assert_eq!(needs_more_input(whole), expected, "{whole:?}");
        }
    }

}
