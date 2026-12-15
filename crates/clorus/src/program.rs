//! Loading a program the way Clojure loads one. Each file is read form by
//! form. A form's required namespaces load first, then its macro calls
//! expand by running the macros, and then it is compiled and loaded into
//! the JIT session. A macro is a function of its call's forms, defined by
//! `defmacro` like any other function, and it can use whatever was loaded
//! before it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use clorus_codegen::namespace_context::NamespaceContext;
use clorus_codegen::CodeGen;
use clorus_runtime::value::{clorus_release, Value};
use clorus_syntax::lexer::{Lexer, Span, Token};
use clorus_syntax::reader::{FileNamespace, Form, Reader, Resolve};
use clorus_syntax::{Expander, Expr, Parser};

use crate::forms;
use crate::load::{Loader, Owned};
use crate::macroexpand::{self, Macros};

/// The namespace the startup stdlib loads into, and core vars live in.
const CORE_NAMESPACE: &str = "user";

/// The namespace a REPL starts in.
const REPL_NAMESPACE: &str = "user";

/// A top-level form as loaded: analyzed, with its macros expanded.
#[derive(Debug, Clone)]
pub struct LoadedForm {
    pub origin: PathBuf,
    /// Its position among the file's top-level forms, from 0.
    pub index: usize,
    /// The namespace it was compiled in, to compile it again (ahead of time).
    pub namespace: NamespaceContext,
    pub expr: Expr,
}

/// A program being loaded into a JIT session.
pub struct Program<'ctx> {
    pub codegen: CodeGen<'ctx>,
    pub loader: Loader<'ctx>,
    /// The macros the compiler expands itself (`when`, `->`, ...).
    builtins: Expander,
    /// Macros defined so far, by qualified name (`ns/name`).
    macros: HashSet<String>,
    vars: Rc<RefCell<Vars>>,
    loaded: HashSet<String>,
    loading: Vec<String>,
    project_root: PathBuf,
    source_dirs: Vec<String>,
    /// Namespace prefixes of packages that are already compiled.
    precompiled: HashSet<String>,
    forms: Vec<LoadedForm>,
    /// Where REPL input is read and evaluated, kept from one input to the
    /// next; made by the first `eval`.
    repl: Option<ReplScope>,
}

/// The namespace REPL input is in: the reader's view of it (aliases,
/// referred names) and the compiler's.
struct ReplScope {
    file: Rc<FileNamespace>,
    namespace: NamespaceContext,
}

/// The vars defined so far, as syntax-quote qualifies symbols with them.
#[derive(Default, Clone)]
struct Vars {
    by_namespace: HashMap<String, HashSet<String>>,
    /// The private ones (`defn-`, `^:private`), as `namespace/name`.
    private: HashSet<String>,
    /// Core functions the compiler compiles itself.
    intrinsics: HashSet<&'static str>,
}

impl<'ctx> Program<'ctx> {
    /// A session continuing from what `codegen` has compiled so far (the
    /// runtime declarations, any linked library bitcode).
    pub fn new(
        mut codegen: CodeGen<'ctx>,
        project_root: PathBuf,
        source_dirs: Vec<String>,
        precompiled: HashSet<String>,
    ) -> Result<Self, String> {
        let loader = Loader::new(&mut codegen)?;
        let vars = Vars { intrinsics: CodeGen::intrinsic_names().collect(), ..Vars::default() };
        Ok(Program {
            codegen,
            loader,
            builtins: Expander::new(),
            macros: HashSet::new(),
            vars: Rc::new(RefCell::new(vars)),
            loaded: HashSet::new(),
            loading: Vec::new(),
            project_root,
            source_dirs,
            precompiled,
            forms: Vec::new(),
            repl: None,
        })
    }

    /// Evaluate REPL input: each form in it is read, loaded and run in
    /// turn, in the namespace the REPL is in (`user` at first, as `ns` and
    /// `in-ns` leave it), and `each` gets its value. Stops at the first form
    /// that fails to compile or throws.
    pub fn eval(&mut self, source: &str, mut each: impl FnMut(&Owned)) -> Result<(), String> {
        let tokens = Lexer::new(source).tokenize()?;
        let scope = self.repl.get_or_insert_with(|| ReplScope {
            file: Rc::new(FileNamespace::new(REPL_NAMESPACE)),
            namespace: NamespaceContext::new(REPL_NAMESPACE),
        });
        let file = scope.file.clone();
        self.codegen.set_namespace(scope.namespace.clone());
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);
        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            };
            match self.eval_form(&form, &file) {
                Ok(value) => each(&value),
                Err(e) => break Err(e),
            }
        };
        let namespace = self.codegen.get_namespace().clone();
        if let Some(scope) = self.repl.as_mut() {
            scope.namespace = namespace;
        }
        result
    }

    /// Load and run one REPL form. A form that fails to compile leaves no
    /// trace: its code, the vars and macros it would define, the namespaces
    /// it began to load and the aliases it read are all forgotten, so the
    /// session goes on as before it. (A form that compiled and then threw
    /// has run, as in Clojure: what it did stays done.)
    fn eval_form(&mut self, form: &Form, file: &Rc<FileNamespace>) -> Result<Owned, String> {
        // Run what is pending first, so the form compiles into a module of
        // its own that a rollback can discard.
        self.loader.flush(&mut self.codegen)?;
        let checkpoint = self.codegen.checkpoint()?;
        let file_before = FileNamespace::clone(file);
        let vars_before = self.vars.borrow().clone();
        let (macros_before, loaded_before, forms_before) = (self.macros.clone(), self.loaded.clone(), self.forms.len());

        file.observe(form);
        match self.load_form(Path::new("REPL"), 0, form, file) {
            Ok(()) => self.loader.flush(&mut self.codegen),
            Err(e) => {
                self.codegen.rollback(checkpoint);
                self.loader.discard_pending();
                file.restore(&file_before);
                *self.vars.borrow_mut() = vars_before;
                self.macros = macros_before;
                self.loaded = loaded_before;
                self.forms.truncate(forms_before);
                self.loading.clear();
                Err(e)
            }
        }
    }

    /// The namespace REPL input is evaluated in.
    pub fn repl_namespace(&self) -> String {
        self.repl.as_ref().map(|scope| scope.file.namespace()).unwrap_or_else(|| REPL_NAMESPACE.to_string())
    }

    /// Start the REPL in `namespace` (a loaded program's), as if by
    /// `(ns namespace)`.
    pub fn enter_namespace(&mut self, namespace: &str) {
        self.repl = Some(ReplScope {
            file: Rc::new(FileNamespace::new(namespace)),
            namespace: NamespaceContext::new(namespace),
        });
    }

    /// The names a REPL completes: core vars, and the REPL namespace's own
    /// and referred ones.
    pub fn var_names(&self) -> Vec<String> {
        let vars = self.vars.borrow();
        let namespace = self.repl_namespace();
        let mut names: Vec<String> = [CORE_NAMESPACE, namespace.as_str()]
            .iter()
            .filter_map(|ns| vars.by_namespace.get(*ns))
            .flatten()
            .cloned()
            .chain(vars.intrinsics.iter().map(|name| name.to_string()))
            .chain(self.macros.iter().filter_map(|name| name.rsplit_once('/').map(|(_, short)| short.to_string())))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Load the startup stdlib into the core namespace.
    pub fn load_stdlib(&mut self) -> Result<(), String> {
        for relative in crate::toolchain::STARTUP_STDLIB {
            let path = crate::toolchain::stdlib_file(relative)?;
            self.load_path(&path, Some(CORE_NAMESPACE))?;
            self.loaded.insert(crate::toolchain::namespace_of_stdlib_file(relative));
        }
        Ok(())
    }

    /// Load a program's file, after the namespaces it requires. Returns the
    /// namespace the file is in.
    pub fn load_file(&mut self, path: &Path) -> Result<String, String> {
        self.load_path(path, None)
    }

    /// The forms loaded so far, in load order.
    pub fn forms(&self) -> &[LoadedForm] {
        &self.forms
    }

    /// Load `path`. With `namespace`, its forms load into that namespace
    /// whatever its `ns` form says. Returns the namespace the file ends in.
    fn load_path(&mut self, path: &Path, namespace: Option<&str>) -> Result<String, String> {
        let shown = self.shown_path(path);
        let source = std::fs::read_to_string(path).map_err(|e| format!("Failed to read {shown}: {e}"))?;
        let tokens = Lexer::new(&source).tokenize().map_err(|e| format!("Parse error in {shown}: {e}"))?;

        let saved = self.codegen.get_namespace().clone();
        self.codegen.set_namespace(NamespaceContext::new(namespace.unwrap_or(CORE_NAMESPACE)));
        self.builtins.enter_file();
        let file = Rc::new(FileNamespace::new(namespace.unwrap_or(CORE_NAMESPACE)));
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);

        let mut index = 0;
        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok(file.namespace()),
                Err(e) => break Err(format!("Parse error in {shown}: {e}")),
            };
            if namespace.is_some() && is_ns_form(&form) {
                index += 1;
                continue;
            }
            file.observe(&form);
            if let Err(e) = self.load_form(path, index, &form, &file) {
                break Err(format!("{shown}, form {} {}: {e}", index + 1, summary(&form)));
            }
            index += 1;
        };
        self.codegen.set_namespace(saved);
        result
    }

    fn load_form(&mut self, path: &Path, index: usize, form: &Form, file: &FileNamespace) -> Result<(), String> {
        let mut host = MacroHost {
            codegen: &mut self.codegen,
            loader: &mut self.loader,
            builtins: &mut self.builtins,
            macros: &self.macros,
            file,
        };
        let expanded = macroexpand::expand_all(form, &mut host)?;
        let (expanded, defined_macro) = defmacro_as_function(expanded, &file.namespace());
        self.check_private_access(&expanded, file)?;

        let mut tokens = Vec::new();
        expanded.to_tokens(&mut tokens);
        tokens.push(Token::Eof(Span::dummy()));
        for mut expr in Parser::new(tokens).parse()? {
            for module in required_namespaces(&expr) {
                self.require(&module)?;
            }
            self.refer_all(&mut expr, file);
            // A namespace an `ns` form makes is loaded, as Clojure's `ns`
            // adds it to *loaded-libs*: requiring it does not look for a file.
            if let Expr::Ns { name, .. } = &expr {
                self.loaded.insert(name.clone());
            }
            let expr = self.builtins.expand_form(&expr);
            if let Some((name, private)) = defined_name(&expr) {
                let namespace = self.codegen.get_namespace().current.clone();
                let mut vars = self.vars.borrow_mut();
                if private {
                    vars.private.insert(format!("{namespace}/{name}"));
                }
                vars.by_namespace.entry(namespace).or_default().insert(name);
            }
            let namespace = self.codegen.get_namespace().clone();
            self.loader.load(&mut self.codegen, &expr)?;
            self.forms.push(LoadedForm { origin: path.to_path_buf(), index, namespace, expr });
        }
        if let Some(name) = defined_macro {
            self.macros.insert(name);
        }
        Ok(())
    }

    /// Clojure's rule that code reaches another namespace's private var
    /// only through the var itself (`#'ns/name`): a qualified symbol naming
    /// one anywhere else in `form` (fully expanded) is an error.
    fn check_private_access(&self, form: &Form, file: &FileNamespace) -> Result<(), String> {
        match form {
            Form::Symbol(symbol) => {
                let Some((prefix, name)) = symbol.split_once('/').filter(|(p, n)| !p.is_empty() && !n.is_empty()) else {
                    return Ok(());
                };
                let namespace = file.alias(prefix).unwrap_or_else(|| clorus_syntax::parser::canonical_namespace(prefix));
                if namespace != file.namespace() && self.vars.borrow().private.contains(&format!("{namespace}/{name}")) {
                    return Err(format!("var: #'{namespace}/{name} is not public"));
                }
                Ok(())
            }
            Form::List(items) => match items.first() {
                Some(Form::Symbol(head)) if matches!(head.rsplit('/').next(), Some("quote" | "var")) => Ok(()),
                _ => items.iter().try_for_each(|item| self.check_private_access(item, file)),
            },
            Form::Vector(items) | Form::Set(items) => items.iter().try_for_each(|item| self.check_private_access(item, file)),
            Form::Map(entries) => entries.iter().try_for_each(|(key, value)| {
                self.check_private_access(key, file)?;
                self.check_private_access(value, file)
            }),
            Form::Meta { form, .. } => self.check_private_access(form, file),
            _ => Ok(()),
        }
    }

    /// Make `:refer :all` in `expr`'s require specs the list of the public
    /// vars each namespace defines (loaded by now), as Clojure refers them,
    /// and tell the reader of `file` about them.
    fn refer_all(&self, expr: &mut Expr, file: &FileNamespace) {
        let specs = match expr {
            Expr::Ns { requires, .. } => requires,
            Expr::Require { specs } => specs,
            _ => return,
        };
        let vars = self.vars.borrow();
        for spec in specs.iter_mut().filter(|spec| spec.refer_all) {
            let mut public: Vec<&String> = vars
                .by_namespace
                .get(&spec.module)
                .into_iter()
                .flatten()
                .filter(|name| !vars.private.contains(&format!("{}/{name}", spec.module)))
                .collect();
            public.sort();
            for name in public {
                file.refer(name, &spec.module);
                if !spec.refer.contains(name) {
                    spec.refer.push(name.clone());
                }
            }
            spec.refer_all = false;
        }
    }

    /// `path` as messages show it: relative to the project, or to the
    /// standard library's directory (`clorus/core.clr`), when it is in one.
    fn shown_path(&self, path: &Path) -> String {
        let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let absolute = canonical(path);
        std::iter::once(self.project_root.clone())
            .chain(crate::toolchain::stdlib_dirs())
            .find_map(|root| absolute.strip_prefix(canonical(&root)).ok().map(Path::to_path_buf))
            .unwrap_or_else(|| path.to_path_buf())
            .display()
            .to_string()
    }

    /// Load the namespace `namespace`, unless it is loaded, being loaded, or
    /// provided already compiled.
    fn require(&mut self, namespace: &str) -> Result<(), String> {
        if self.loaded.contains(namespace)
            || self.loading.iter().any(|n| n == namespace)
            || self.precompiled.iter().any(|prefix| namespace.starts_with(prefix.as_str()))
        {
            return Ok(());
        }
        let path = crate::toolchain::resolve_namespace(namespace, &self.project_root, &self.source_dirs)?;
        self.loading.push(namespace.to_string());
        let result = self.load_path(&path, None);
        self.loading.pop();
        let loaded_as = result?;
        if loaded_as != namespace {
            eprintln!(
                "Warning: {} is loaded as namespace {namespace} but declares (ns {loaded_as})",
                path.display()
            );
        }
        self.loaded.insert(namespace.to_string());
        Ok(())
    }
}

/// Runs macros for the expander: each is a function loaded into the session.
struct MacroHost<'a, 'ctx> {
    codegen: &'a mut CodeGen<'ctx>,
    loader: &'a mut Loader<'ctx>,
    builtins: &'a mut Expander,
    macros: &'a HashSet<String>,
    file: &'a FileNamespace,
}

impl Macros for MacroHost<'_, '_> {
    fn resolve(&self, symbol: &str) -> Option<String> {
        let candidates = match symbol.split_once('/') {
            Some((namespace, name)) if !namespace.is_empty() && !name.is_empty() => {
                let namespace = self
                    .file
                    .alias(namespace)
                    .unwrap_or_else(|| clorus_syntax::parser::canonical_namespace(namespace));
                vec![format!("{}/{name}", core_as_root(&namespace))]
            }
            _ => {
                let mut candidates = vec![format!("{}/{symbol}", self.file.namespace())];
                candidates.extend(self.file.referred(symbol).map(|namespace| format!("{namespace}/{symbol}")));
                candidates.push(format!("{CORE_NAMESPACE}/{symbol}"));
                candidates
            }
        };
        candidates.into_iter().find(|name| self.macros.contains(name))
    }

    fn expand(&mut self, name: &str, form: &Form, args: &[Form], locals: Option<&[String]>) -> Result<Form, String> {
        // The macro, and what it uses, run before it can.
        self.loader.flush(self.codegen)?;
        let (namespace, short) = name.rsplit_once('/').expect("macro names are qualified");
        let function = self
            .codegen
            .var_symbol(namespace, short)
            .and_then(|symbol| self.loader.global_value(&symbol))
            .filter(|f| !f.is_null())
            .ok_or_else(|| format!("macro {name} is not defined yet"))?;

        // (macro &form &env args...); &env maps each local to nil, and is
        // nil itself where no local is bound.
        let env = match locals {
            Some(locals) => Form::Map(locals.iter().map(|l| (Form::Symbol(l.clone()), Form::Nil)).collect()),
            None => Form::Nil,
        };
        let values: Vec<*mut Value> =
            [form, &env].into_iter().chain(args).map(forms::to_value).collect();
        let result = clorus_runtime::function::clorus_function_call(function, values.as_ptr(), values.len() as i32);
        values.into_iter().for_each(|v| clorus_release(v));

        let expansion = if clorus_runtime::value::clorus_is_exception(result) {
            Err(format!("macro {name} threw {}", crate::load::printed(clorus_runtime::value::clorus_exception_payload(result))))
        } else {
            forms::from_value(result).map_err(|e| format!("{e} (expanding {name})"))
        };
        clorus_release(result);
        expansion
    }

    fn expand_builtin(&mut self, form: &Form) -> Result<Option<Form>, String> {
        if !matches!(form, Form::List(items) if matches!(items.first(), Some(Form::Symbol(_)))) {
            return Ok(None);
        }
        let mut tokens = Vec::new();
        form.to_tokens(&mut tokens);
        tokens.push(Token::Eof(Span::dummy()));
        let mut exprs = Parser::new(tokens).parse()?;
        let expr = match (exprs.pop(), exprs.is_empty()) {
            (Some(expr), true) => expr,
            _ => return Ok(None),
        };
        self.builtins.expand_once_data(&expr).map(|data| data_form(&data)).transpose()
    }
}

/// A form from data the compiler built (the expansion of a built-in macro).
fn data_form(expr: &Expr) -> Result<Form, String> {
    let all = |items: &[Expr]| items.iter().map(data_form).collect::<Result<Vec<_>, _>>();
    Ok(match expr {
        Expr::Nil => Form::Nil,
        Expr::Bool(b) => Form::Bool(*b),
        Expr::Long(n) => Form::Long(*n),
        Expr::Double(n) => Form::Double(*n),
        Expr::String(s) => Form::String(s.clone()),
        Expr::Char(c) => Form::Char(*c),
        Expr::Symbol(s) => Form::Symbol(s.clone()),
        Expr::Keyword(k) => Form::Keyword(k.clone()),
        Expr::List(items) => Form::List(all(items)?),
        Expr::Vector(items) => Form::Vector(all(items)?),
        Expr::Set(items) => Form::Set(all(items)?),
        Expr::Map(entries) => Form::Map(
            entries.iter().map(|(k, v)| Ok((data_form(k)?, data_form(v)?))).collect::<Result<_, String>>()?,
        ),
        Expr::Quote { expr } => Form::List(vec![Form::Symbol("quote".into()), data_form(expr)?]),
        other => return Err(format!("macroexpand: cannot show {other:?} as data")),
    })
}

/// How syntax-quote qualifies a symbol: with the namespace it resolves to
/// where it is read, as Clojure does.
struct Qualifier {
    file: Rc<FileNamespace>,
    vars: Rc<RefCell<Vars>>,
}

impl Resolve for Qualifier {
    fn namespace(&self) -> String {
        self.file.namespace()
    }
    fn alias(&self, alias: &str) -> Option<String> {
        self.file.alias(alias)
    }
    fn resolve(&self, symbol: &str) -> Option<String> {
        let vars = self.vars.borrow();
        let defined_in = |namespace: &str| vars.by_namespace.get(namespace).is_some_and(|names| names.contains(symbol));
        let current = self.file.namespace();
        if defined_in(&current) {
            None
        } else if let Some(referred) = self.file.resolve(symbol) {
            Some(referred)
        } else if defined_in(CORE_NAMESPACE)
            || vars.intrinsics.contains(symbol)
            || clorus_syntax::reader::is_analyzed_form(symbol)
        {
            Some(format!("clojure.core/{symbol}"))
        } else {
            None
        }
    }
}

/// The core namespace's definitions live in the root namespace.
fn core_as_root(namespace: &str) -> &str {
    match namespace {
        "clorus.core" | "clojure.core" => CORE_NAMESPACE,
        other => other,
    }
}

/// `(defmacro name doc? attrs? [params] body...)`, and its multi-arity
/// form, as the function it defines: `(defn ^:macro name ...)` taking the
/// call's form and the locals at the call (`&form`, `&env`) before its own
/// arguments. Returns the qualified name of the macro it defines.
fn defmacro_as_function(form: Form, namespace: &str) -> (Form, Option<String>) {
    let Form::List(items) = &form else { return (form, None) };
    let is_defmacro = matches!(items.first(), Some(Form::Symbol(h)) if h == "defmacro" || h.ends_with("/defmacro"));
    let mut name_form = items.get(1);
    while let Some(Form::Meta { form: inner, .. }) = name_form {
        name_form = Some(inner.as_ref());
    }
    let name = match name_form {
        Some(Form::Symbol(name)) if is_defmacro => name.clone(),
        _ => return (form, None),
    };
    let implicit = |params: &Form| match params {
        Form::Vector(params) => {
            let mut all = vec![Form::Symbol("&form".into()), Form::Symbol("&env".into())];
            all.extend(params.iter().cloned());
            Form::Vector(all)
        }
        other => other.clone(),
    };
    let mut out = vec![
        Form::Symbol("defn".into()),
        Form::Meta {
            meta: Box::new(Form::Map(vec![(Form::Keyword("macro".into()), Form::Bool(true))])),
            form: Box::new(items[1].clone()),
        },
    ];
    for item in &items[2..] {
        match item {
            Form::Vector(_) => out.push(implicit(item)),
            Form::List(arity) if matches!(arity.first(), Some(Form::Vector(_))) => {
                let mut arity = arity.clone();
                arity[0] = implicit(&arity[0]);
                out.push(Form::List(arity));
            }
            other => out.push(other.clone()),
        }
    }
    (Form::List(out), Some(format!("{namespace}/{name}")))
}

fn is_ns_form(form: &Form) -> bool {
    matches!(form, Form::List(items) if matches!(items.first(), Some(Form::Symbol(s)) if s == "ns"))
}

/// The namespaces an `ns` or `require` form requires.
fn required_namespaces(expr: &Expr) -> Vec<String> {
    match expr {
        Expr::Ns { requires, .. } => requires.iter().map(|spec| spec.module.clone()).collect(),
        Expr::Require { specs } => specs.iter().map(|spec| spec.module.clone()).collect(),
        _ => Vec::new(),
    }
}

/// The var a top-level form defines, if it defines one by name, and
/// whether it is private.
fn defined_name(expr: &Expr) -> Option<(String, bool)> {
    match expr {
        Expr::Def { name, metadata, .. } | Expr::Defn { name, metadata, .. } | Expr::DefnMulti { name, metadata, .. } => {
            let private = metadata.iter().flatten().any(|(key, value)| {
                *key == Expr::Keyword("private".into()) && !matches!(value, Expr::Bool(false) | Expr::Nil)
            });
            Some((name.clone(), private))
        }
        _ => None,
    }
}

/// A form for an error message, shortened.
fn summary(form: &Form) -> String {
    let text = form.to_string();
    match text.char_indices().nth(60) {
        Some((cut, _)) => format!("`{}...`", &text[..cut]),
        None => format!("`{text}`"),
    }
}

#[cfg(test)]
mod tests {
    use super::summary;
    use clorus_syntax::lexer::Lexer;
    use clorus_syntax::reader::{FileNamespace, Form, Reader};

    fn read(source: &str) -> Form {
        let tokens = Lexer::new(source).tokenize().unwrap();
        let file = FileNamespace::new("user");
        Reader::new(tokens, &file).read_top().unwrap().unwrap()
    }

    #[test]
    fn summary_shows_a_short_form_whole() {
        assert_eq!(summary(&read("(missing-fn 42)")), "`(missing-fn 42)`");
    }

    #[test]
    fn summary_cuts_a_long_form_at_sixty_characters() {
        let text = summary(&read("(defn f [] (str \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"))"));
        assert!(text.starts_with("`(defn f [] (str"));
        assert!(text.ends_with("...`"));
        assert_eq!(text.chars().count(), 60 + "``...".len());
    }
}
