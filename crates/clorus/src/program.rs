//! Loading a program the way Clojure loads one. Each file is read form by
//! form. A form's required namespaces load first, then its macro calls
//! expand by running the macros, and then it is compiled and loaded into
//! the JIT session. A macro is a function of its call's forms, defined by
//! `defmacro` like any other function, and it can use whatever was loaded
//! before it.

use clorus_syntax::pos::Pos;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use clorus_codegen::namespace_context::NamespaceContext;
use clorus_codegen::CodeGen;
use clorus_runtime::value::{clorus_release, Value};
use clorus_syntax::lexer::{Lexer, Span, Token};
use clorus_syntax::reader::{FileNamespace, Form, Reader, Resolve};
use clorus_syntax::{Expr, Parser};

use crate::diagnostic;
use clorus_codegen::{ErrorPlace, ErrorSubject};
use crate::forms;
use crate::load::{Loader, Owned};
use crate::macroexpand::{self, Macros};
use crate::stdlib_cache;

/// The namespace the startup stdlib loads into, and core vars live in.
const CORE_NAMESPACE: &str = "clojure.core";

/// The namespace a REPL starts in, and a file without an `ns` form loads
/// into, as Clojure's `*ns*` starts as `user`.
const USER_NAMESPACE: &str = "user";

/// A top-level form as loaded: analyzed, with its macros expanded.
#[derive(Debug, Clone)]
pub struct LoadedForm {
    pub origin: PathBuf,
    /// Where it is in its source, `path:line:column`, as errors give it.
    pub location: String,
    /// The namespace it was compiled in, to compile it again (ahead of time).
    pub namespace: NamespaceContext,
    pub expr: Expr,
}

/// A program being loaded into a JIT session.
pub struct Program<'ctx> {
    pub codegen: CodeGen<'ctx>,
    pub loader: Loader<'ctx>,
    /// Macros defined so far, by qualified name (`ns/name`).
    macros: HashSet<String>,
    vars: Rc<RefCell<Vars>>,
    loaded: HashSet<String>,
    loading: Vec<String>,
    project_root: PathBuf,
    source_dirs: Vec<String>,
    /// Where an error the program found itself (not the compiler) in the
    /// form being loaded is, for `locate`.
    error_place: Option<ErrorPlace>,
    /// The file whose forms are being compiled, as errors show it.
    codegen_source_file: String,
    /// Namespace prefixes of packages that are already compiled.
    precompiled: HashSet<String>,
    forms: Vec<LoadedForm>,
    /// Where REPL input is read and evaluated, kept from one input to the
    /// next; made by the first `eval`.
    repl: Option<ReplScope>,
    /// The namespace `*ns*` names when the code loaded so far has run.
    runtime_namespace: Option<String>,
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
            macros: HashSet::new(),
            vars: Rc::new(RefCell::new(vars)),
            loaded: HashSet::new(),
            loading: Vec::new(),
            project_root,
            source_dirs,
            error_place: None,
            codegen_source_file: String::new(),
            precompiled,
            forms: Vec::new(),
            repl: None,
            runtime_namespace: None,
        })
    }

    /// Evaluate REPL input: each form in it is read, loaded and run in
    /// turn, in the namespace the REPL is in (`user` at first, as `ns` and
    /// `in-ns` leave it), and `each` gets its value. Stops at the first form
    /// that fails to compile or throws.
    pub fn eval(&mut self, source: &str, mut each: impl FnMut(&Owned)) -> Result<(), String> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().map_err(|e| {
            let (line, column) = lexer.location();
            diagnostic::reading(&format!("REPL:{line}:{column}"), Some(source), &e, line)
        })?;
        let scope = self.repl.get_or_insert_with(|| ReplScope {
            file: Rc::new(FileNamespace::new(USER_NAMESPACE)),
            namespace: NamespaceContext::new(USER_NAMESPACE),
        });
        let file = scope.file.clone();
        self.codegen.set_namespace(scope.namespace.clone());
        self.codegen.set_source_file("REPL");
        self.codegen_source_file = "REPL".to_string();
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);
        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok(()),
                Err(e) => {
                    let form_line = reader.form_start().line;
                    break Err(diagnostic::reading(&location("REPL", reader.location()), Some(source), &e, form_line));
                }
            };
            match self.eval_form(&form, &location("REPL", reader.form_start()), source, &file) {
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
    fn eval_form(&mut self, form: &Form, at: &str, source: &str, file: &Rc<FileNamespace>) -> Result<Owned, String> {
        // Run what is pending first, so the form compiles into a module of
        // its own that a rollback can discard.
        self.loader.flush(&mut self.codegen)?;
        let checkpoint = self.codegen.checkpoint()?;
        let file_before = FileNamespace::clone(file);
        let vars_before = self.vars.borrow().clone();
        let (macros_before, loaded_before, forms_before) = (self.macros.clone(), self.loaded.clone(), self.forms.len());
        let runtime_namespace_before = self.runtime_namespace.clone();

        file.observe(form);
        match self.load_form(Path::new("REPL"), at, form, file) {
            Ok(()) => self.loader.flush(&mut self.codegen),
            Err(e) => {
                let e = self.locate(e, at, Some(source)).message();
                self.codegen.rollback(checkpoint);
                self.loader.discard_pending();
                file.restore(&file_before);
                *self.vars.borrow_mut() = vars_before;
                self.macros = macros_before;
                self.loaded = loaded_before;
                self.forms.truncate(forms_before);
                self.runtime_namespace = runtime_namespace_before;
                self.loading.clear();
                Err(e)
            }
        }
    }

    /// The namespace REPL input is evaluated in.
    pub fn repl_namespace(&self) -> String {
        self.repl.as_ref().map(|scope| scope.file.namespace()).unwrap_or_else(|| USER_NAMESPACE.to_string())
    }

    /// An error the top-level form at `form_at` (in `source`, or its file)
    /// raised, as a diagnostic: placed where the compiler found it, with
    /// the name likely meant when it is about a misspelt one.
    fn locate(&mut self, error: LoadError, form_at: &str, source: Option<&str>) -> LoadError {
        let found = self.codegen.take_error_place();
        let place = self.error_place.take().or(found);
        match error {
            LoadError::Here(message) => {
                let subject = place.as_ref().and_then(|p| p.subject.as_ref());
                let help = subject.and_then(|s| self.suggestion(s)).into_iter().collect();
                LoadError::At(diagnostic::compiling(form_at, source, &message, place, help))
            }
            located => located,
        }
    }

    /// What `subject`'s unresolved symbol likely meant: a local in scope or
    /// a var of the namespace or of clojure.core with a close name; for
    /// `a/x`, a var of `a`'s namespace, or the namespace `a` abbreviates
    /// when no alias `a` is required.
    fn suggestion(&self, subject: &ErrorSubject) -> Option<String> {
        if let Some(help) = &subject.help {
            return Some(help.clone());
        }
        let locals = subject.unresolved_among.as_ref()?;
        let vars = self.vars.borrow();
        let namespace = self.codegen.get_namespace();
        let public = |ns: &str| -> Vec<String> {
            vars.by_namespace
                .get(ns)
                .into_iter()
                .flatten()
                .filter(|name| !name.starts_with("__") && !vars.private.contains(&format!("{ns}/{name}")))
                .cloned()
                .collect()
        };
        if let Some((alias, name)) = subject.symbol.split_once('/').filter(|(a, n)| !a.is_empty() && !n.is_empty()) {
            let target = namespace.aliases.get(alias).map(String::as_str).unwrap_or(alias);
            if vars.by_namespace.contains_key(target) {
                let names = public(target);
                return diagnostic::similar(name, names.iter().map(String::as_str))
                    .map(|found| format!("`{alias}/{found}` exists"));
            }
            return crate::toolchain::available_namespaces(&self.project_root, &self.source_dirs)
                .into_iter()
                .find(|ns| ns.rsplit('.').next().is_some_and(|last| last.starts_with(alias)))
                .map(|ns| format!("no namespace is required as `{alias}` here: add `(:require [{ns} :as {alias}])` to the ns form"));
        }
        let symbol = subject.symbol.as_str();
        if let Some(local) = diagnostic::similar(symbol, locals.iter().map(String::as_str)) {
            return Some(format!("a local with a similar name exists: `{local}`"));
        }
        let mut names = public(&namespace.current);
        names.extend(public(CORE_NAMESPACE));
        diagnostic::similar(symbol, names.iter().map(String::as_str))
            .map(|var| format!("a var with a similar name exists: `{var}`"))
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

    /// Load the startup stdlib into the core namespace. What loading it
    /// gives is cached (see `stdlib_cache`): a later run with the same
    /// sources and the same compiler compiles the forms it recorded instead
    /// of reading and expanding the sources again.
    pub fn load_stdlib(&mut self) -> Result<(), String> {
        let mut sources = Vec::new();
        for relative in crate::toolchain::STARTUP_STDLIB {
            let path = crate::toolchain::stdlib_file(relative)?;
            let text = std::fs::read_to_string(&path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
            sources.push((path, text));
        }
        let cache = crate::toolchain::cache_dir().zip(stdlib_cache::key(&sources));
        if let Some(stdlib) = cache.as_ref().and_then(|(dir, key)| stdlib_cache::read(dir, key)) {
            return self.load_cached_stdlib(stdlib);
        }

        let first = self.forms.len();
        for (relative, (path, _)) in crate::toolchain::STARTUP_STDLIB.iter().zip(&sources) {
            self.load_path(path, Some(CORE_NAMESPACE)).map_err(LoadError::message)?;
            self.loaded.insert(crate::toolchain::namespace_of_stdlib_file(relative));
        }
        if let Some((dir, key)) = &cache {
            // A cache that cannot be written leaves every run to load the
            // sources, as without one.
            let _ = stdlib_cache::write(dir, key, &self.loaded_stdlib(first));
        }
        Ok(())
    }

    /// What loading the standard library gave, its forms from `first` on.
    fn loaded_stdlib(&self, first: usize) -> stdlib_cache::LoadedStdlib {
        let forms = &self.forms[first..];
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        for form in forms {
            if files.iter().all(|(path, _)| *path != form.origin) {
                let text = std::fs::read_to_string(&form.origin).unwrap_or_default();
                files.push((form.origin.clone(), stdlib_cache::content_hash(&text)));
            }
        }
        let vars = self.vars.borrow();
        stdlib_cache::LoadedStdlib {
            forms: forms
                .iter()
                .map(|form| stdlib_cache::CachedForm {
                    origin: form.origin.clone(),
                    location: form.location.clone(),
                    namespace: form.namespace.clone(),
                    expr: form.expr.clone(),
                })
                .collect(),
            macros: self.macros.clone(),
            vars: vars.by_namespace.clone(),
            private: vars.private.clone(),
            loaded: self.loaded.clone(),
            runtime_namespace: self.runtime_namespace.clone(),
            files,
        }
    }

    /// Load the standard library from what a run before recorded: each
    /// form compiled in the namespace it was compiled in then.
    fn load_cached_stdlib(&mut self, stdlib: stdlib_cache::LoadedStdlib) -> Result<(), String> {
        let saved = self.codegen.get_namespace().clone();
        for form in stdlib.forms {
            self.codegen.set_namespace(form.namespace.clone());
            self.codegen.set_source_file(crate::diagnostic::file_of(&form.location));
            if let Err(e) = self.loader.load(&mut self.codegen, &form.expr) {
                self.codegen.set_namespace(saved);
                let e = self.locate(LoadError::Here(e), &form.location, None).message();
                return Err(e);
            }
            self.forms.push(LoadedForm {
                origin: form.origin,
                location: form.location,
                namespace: form.namespace,
                expr: form.expr,
            });
        }
        self.codegen.set_namespace(saved);
        self.macros.extend(stdlib.macros);
        let mut vars = self.vars.borrow_mut();
        for (namespace, names) in stdlib.vars {
            vars.by_namespace.entry(namespace).or_default().extend(names);
        }
        vars.private.extend(stdlib.private);
        drop(vars);
        self.loaded.extend(stdlib.loaded);
        self.runtime_namespace = stdlib.runtime_namespace;
        Ok(())
    }

    /// Load a program's file, after the namespaces it requires. Returns the
    /// namespace the file is in.
    pub fn load_file(&mut self, path: &Path) -> Result<String, String> {
        let namespace = self.load_path(path, None).map_err(LoadError::message)?;
        // As in Clojure, the program runs (`-main`) in `user`.
        self.set_runtime_namespace(path, USER_NAMESPACE)?;
        Ok(namespace)
    }

    /// Make `*ns*` name `namespace` when the code loaded so far has run, as
    /// Clojure's loading sets it to the namespace each form is read in.
    fn set_runtime_namespace(&mut self, path: &Path, namespace: &str) -> Result<(), String> {
        if self.runtime_namespace.as_deref() == Some(namespace) {
            return Ok(());
        }
        let expr = Expr::Call {
            func: "__clorus_set_ns".to_string(),
            args: vec![Expr::String(namespace.to_string())],
            pos: Pos::NONE,
        };
        let saved = self.codegen.get_namespace().clone();
        self.codegen.set_namespace(NamespaceContext::new(CORE_NAMESPACE));
        let loaded = self.loader.load(&mut self.codegen, &expr);
        let compiled_in = self.codegen.get_namespace().clone();
        self.codegen.set_namespace(saved);
        loaded?;
        self.forms.push(LoadedForm {
            origin: path.to_path_buf(),
            location: path.display().to_string(),
            namespace: compiled_in,
            expr,
        });
        self.runtime_namespace = Some(namespace.to_string());
        Ok(())
    }

    /// The forms loaded so far, in load order.
    pub fn forms(&self) -> &[LoadedForm] {
        &self.forms
    }

    /// Load `path`. With `namespace`, its forms load into that namespace
    /// whatever its `ns` form says. Returns the namespace the file ends in.
    fn load_path(&mut self, path: &Path, namespace: Option<&str>) -> Result<String, LoadError> {
        let shown = self.shown_path(path);
        let source = std::fs::read_to_string(path).map_err(|e| format!("Failed to read {shown}: {e}"))?;
        let mut lexer = Lexer::new(&source);
        let tokens = lexer.tokenize().map_err(|e| {
            let (line, column) = lexer.location();
            LoadError::At(diagnostic::reading(&format!("{shown}:{line}:{column}"), Some(&source), &e, line))
        })?;

        let saved = self.codegen.get_namespace().clone();
        let saved_file = std::mem::replace(&mut self.codegen_source_file, shown.clone());
        self.codegen.set_source_file(&shown);
        let initial = namespace.unwrap_or(USER_NAMESPACE);
        self.codegen.set_namespace(NamespaceContext::new(initial));
        let file = Rc::new(FileNamespace::new(initial));
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);

        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok(file.namespace()),
                Err(e) => {
                    let form_line = reader.form_start().line;
                    let at = location(&shown, reader.location());
                    break Err(LoadError::At(diagnostic::reading(&at, Some(&source), &e, form_line)));
                }
            };
            if namespace.is_some() && is_ns_form(&form) {
                continue;
            }
            file.observe(&form);
            let at = location(&shown, reader.form_start());
            if let Err(e) = self.load_form(path, &at, &form, &file) {
                break Err(self.locate(e, &at, Some(&source)));
            }
        };
        self.codegen.set_namespace(saved);
        self.codegen.set_source_file(&saved_file);
        self.codegen_source_file = saved_file;
        result
    }

    fn load_form(&mut self, path: &Path, at: &str, form: &Form, file: &FileNamespace) -> Result<(), LoadError> {
        let mut host = MacroHost {
            codegen: &mut self.codegen,
            loader: &mut self.loader,
            macros: &self.macros,
            file,
        };
        let expanded = macroexpand::expand_all(form, &mut host)?;
        let (expanded, defined_macro) = defmacro_as_function(expanded, &file.namespace());
        if let Err((message, place)) = self.check_private_access(&expanded, Pos::NONE, file) {
            self.error_place = Some(place);
            return Err(LoadError::Here(message));
        }

        let mut tokens = Vec::new();
        expanded.to_tokens(&mut tokens);
        tokens.push(Token::Eof(Span::dummy()));
        let exprs = Parser::new(tokens).parse().map_err(|e| format!("{e}, in its expansion {expanded}"))?;
        for mut expr in exprs {
            for module in required_namespaces(&expr) {
                self.require(&module)?;
            }
            self.refer_all(&mut expr, file);
            // A namespace an `ns` form makes is loaded, as Clojure's `ns`
            // adds it to *loaded-libs*: requiring it does not look for a file.
            if let Expr::Ns { name, .. } = &expr {
                self.loaded.insert(name.clone());
            }
            let expr = clorus_syntax::destructure::lower(expr);
            if let Some((name, private)) = defined_name(&expr) {
                let namespace = self.codegen.get_namespace().current.clone();
                let mut vars = self.vars.borrow_mut();
                if private {
                    vars.private.insert(format!("{namespace}/{name}"));
                }
                vars.by_namespace.entry(namespace).or_default().insert(name);
            }
            let current = self.codegen.get_namespace().current.clone();
            self.set_runtime_namespace(path, &current)?;
            let namespace = self.codegen.get_namespace().clone();
            self.loader.load(&mut self.codegen, &expr)?;
            self.forms.push(LoadedForm { origin: path.to_path_buf(), location: at.to_string(), namespace, expr });
        }
        if let Some(name) = defined_macro {
            self.macros.insert(name);
        }
        Ok(())
    }

    /// Clojure's rule that code reaches another namespace's private var
    /// only through the var itself (`#'ns/name`): a qualified symbol naming
    /// one anywhere else in `form` (fully expanded) is an error.
    /// `at` is the position of the list `form` is in, where an error
    /// about a symbol in it is placed.
    fn check_private_access(&self, form: &Form, at: Pos, file: &FileNamespace) -> Result<(), (String, ErrorPlace)> {
        match form {
            Form::Symbol(symbol) => {
                let Some((prefix, name)) = symbol.split_once('/').filter(|(p, n)| !p.is_empty() && !n.is_empty()) else {
                    return Ok(());
                };
                let namespace = file.alias(prefix).unwrap_or_else(|| clorus_syntax::parser::canonical_namespace(prefix));
                if namespace != file.namespace() && self.vars.borrow().private.contains(&format!("{namespace}/{name}")) {
                    let subject = ErrorSubject {
                        symbol: symbol.clone(),
                        label: Some("private to its namespace".to_string()),
                        unresolved_among: None,
                        help: None,
                    };
                    let place = ErrorPlace { pos: at, subject: Some(subject) };
                    return Err((format!("var: #'{namespace}/{name} is not public"), place));
                }
                Ok(())
            }
            Form::List(items, pos) => match items.first() {
                Some(Form::Symbol(head)) if matches!(head.rsplit('/').next(), Some("quote" | "var")) => Ok(()),
                _ => items.iter().try_for_each(|item| self.check_private_access(item, pos.or(at), file)),
            },
            Form::Vector(items) | Form::Set(items) => {
                items.iter().try_for_each(|item| self.check_private_access(item, at, file))
            }
            Form::Map(entries) => entries.iter().try_for_each(|(key, value)| {
                self.check_private_access(key, at, file)?;
                self.check_private_access(value, at, file)
            }),
            Form::Meta { form, .. } => self.check_private_access(form, at, file),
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
    /// standard library's directory (`clojure/core.clr`), when it is in one.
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
    fn require(&mut self, namespace: &str) -> Result<(), LoadError> {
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
                vec![format!("{namespace}/{name}")]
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
            Some(format!("{CORE_NAMESPACE}/{symbol}"))
        } else {
            None
        }
    }
}


/// `(defmacro name doc? attrs? [params] body...)`, and its multi-arity
/// form, as the function it defines: `(defn ^:macro name ...)` taking the
/// call's form and the locals at the call (`&form`, `&env`) before its own
/// arguments. Returns the qualified name of the macro it defines.
fn defmacro_as_function(form: Form, namespace: &str) -> (Form, Option<String>) {
    let Form::List(items, pos) = &form else { return (form, None) };
    let pos = *pos;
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
            Form::List(arity, at) if matches!(arity.first(), Some(Form::Vector(_))) => {
                let mut arity = arity.clone();
                arity[0] = implicit(&arity[0]);
                out.push(Form::List(arity, *at));
            }
            other => out.push(other.clone()),
        }
    }
    (Form::List(out, pos), Some(format!("{namespace}/{name}")))
}

fn is_ns_form(form: &Form) -> bool {
    matches!(form, Form::List(items, ..) if matches!(items.first(), Some(Form::Symbol(s)) if s == "ns"))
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
/// A failure loading source. It is located once, at the innermost form
/// it happened in, as Clojure reports it: an error in a required file names
/// that file's form, and the files requiring it leave it as it is.
#[derive(Debug)]
enum LoadError {
    /// Located: the whole message, with where it happened.
    At(String),
    /// Not located yet: the form being loaded is where it happened.
    Here(String),
}

impl From<String> for LoadError {
    fn from(message: String) -> Self {
        LoadError::Here(message)
    }
}

impl LoadError {

    fn message(self) -> String {
        match self {
            LoadError::At(message) | LoadError::Here(message) => message,
        }
    }
}


fn location(shown: &str, at: Span) -> String {
    format!("{shown}:{}:{}", at.line, at.column)
}
