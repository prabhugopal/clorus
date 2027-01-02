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

/// The source `eval` and `load-string` compile from, as errors name it
/// (Clojure's name for it).
const EVAL_SOURCE: &str = "NO_SOURCE_PATH";

/// Where the loader stood when the standard library began loading.
#[derive(Clone, Copy)]
struct LoadStart {
    forms: usize,
    modules: usize,
}

impl LoadStart {
    fn of(loader: &crate::load::Loader) -> Self {
        LoadStart { forms: loader.forms_loaded(), modules: loader.module_ends().len() }
    }

    /// After how many of the `recorded` forms loaded since each module the
    /// loader added since ended. None recorded when the loader loaded forms
    /// that were not recorded: the ends could not be found again from the
    /// recorded forms alone.
    fn module_ends(self, loader: &crate::load::Loader, recorded: usize) -> Vec<usize> {
        if loader.forms_loaded() - self.forms != recorded {
            return Vec::new();
        }
        loader.module_ends()[self.modules..].iter().map(|end| end - self.forms).collect()
    }

    /// The object cache keys of the modules the loader added since, or
    /// none when any was not keyed. Only those modules, each made of the
    /// standard library's forms alone: forms still pending at its end go
    /// into a module with the program's, keyed by its IR as usual.
    fn module_keys(self, loader: &crate::load::Loader) -> Vec<crate::load::ModuleKey> {
        loader.module_keys()[self.modules..].iter().cloned().collect::<Option<Vec<_>>>().unwrap_or_default()
    }
}

/// Whether the file at `path`, of namespace `namespace`, defines `name`
/// at its top level (a `def`, `defn`, `defmacro` or any other `def...`
/// form naming it), read without being loaded.
fn source_defines(path: &Path, namespace: &str, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let Ok(forms) = clorus_syntax::reader::read_all(&text, &FileNamespace::new(namespace)) else { return false };
    forms.iter().any(|form| match form {
        Form::List(items, ..) => matches!(
            (items.first(), items.get(1).map(clorus_syntax::reader::without_meta)),
            (Some(Form::Symbol(head)), Some(Form::Symbol(defined)))
                if head.rsplit('/').next().is_some_and(|h| h.starts_with("def")) && defined == name
        ),
        _ => false,
    })
}

/// Whether a compiled form is one of the program's forms, those a build
/// compiles ahead of time.
#[derive(Clone, Copy, PartialEq)]
enum Record {
    Yes,
    No,
}

thread_local! {
    /// The program whose compiled code this thread is running, if any: the
    /// one `eval` compiles with.
    static RUNNING: std::cell::Cell<*const ()> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// Build the Rust adapters this thread's running program has compiled
/// calls of, as a flush builds them: for an adapter bound on its first call
/// (see `load::Binding`), which code running as the program loads made.
pub(crate) fn prepare_rust() -> Result<(), String> {
    let running = RUNNING.with(|running| running.get());
    if running.is_null() {
        return Err("a Rust function was called on a thread other than the one loading the program, before the program had loaded".to_string());
    }
    // SAFETY: as in `evaluate`: set only while the program runs compiled
    // code on this thread.
    let program = unsafe { &*(running as *const Program) };
    let Ok(mut codegen) = program.codegen.try_borrow_mut() else {
        return Err("a Rust function was called while the program was compiling".to_string());
    };
    codegen.prepare_rust_calls()
}

/// The evaluator `eval` uses (see `clorus_runtime::eval`): this thread's
/// running program, which compiled the code calling it.
fn evaluate(input: clorus_runtime::eval::Input) -> *mut Value {
    let running = RUNNING.with(|running| running.get());
    if running.is_null() {
        return clorus_runtime::error::raise(
            clorus_runtime::error::Kind::Unsupported,
            "eval runs only on the thread that loads the program, not in a future or another thread",
        );
    }
    // SAFETY: `running` is set (by `Program::running`) only while the
    // program it points to runs compiled code on this thread, and unset
    // when that returns; the code calling eval is part of that, so the
    // program is alive. Its lifetime parameter is erased: it is used only
    // within this call, within the program's lifetime.
    let program = unsafe { &*(running as *const Program<'static>) };
    program.evaluate(input)
}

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
///
/// Its state is in cells, borrowed only while a step of compiling uses it,
/// never while compiled code runs: code that runs (a top-level form, a
/// macro, `-main`) may compile more through the program, as `eval` does,
/// and so may find any of it borrowed only by a mistake, which panics.
pub struct Program<'ctx> {
    pub codegen: RefCell<CodeGen<'ctx>>,
    loader: RefCell<Loader<'ctx>>,
    /// Macros defined so far, by qualified name (`ns/name`).
    macros: RefCell<HashSet<String>>,
    vars: Rc<RefCell<Vars>>,
    loaded: RefCell<HashSet<String>>,
    loading: RefCell<Vec<String>>,
    project_root: PathBuf,
    source_dirs: Vec<String>,
    /// Where an error the program found itself (not the compiler) in the
    /// form being loaded is, for `locate`.
    error_place: RefCell<Option<ErrorPlace>>,
    /// The file whose forms are being compiled, as errors show it.
    codegen_source_file: RefCell<String>,
    forms: RefCell<Vec<LoadedForm>>,
    /// Where REPL input is read and evaluated, kept from one input to the
    /// next; made by the first `eval`.
    repl: RefCell<Option<ReplScope>>,
    /// The namespace `*ns*` names when the code loaded so far has run.
    runtime_namespace: RefCell<Option<String>>,
    /// What `*file*` names when the code loaded so far has run.
    runtime_file: RefCell<Option<String>>,
    /// The namespaces `in-ns` left, as the compiler and the reader knew
    /// them (their aliases and refers), to go back to.
    left: RefCell<HashMap<String, (NamespaceContext, FileNamespace)>>,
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
    ) -> Result<Self, String> {
        let loader = Loader::new(&mut codegen)?;
        // Where a var's :file is, for clojure.repl/source.
        clorus_runtime::sources::set_roots(std::iter::once(project_root.clone()).chain(crate::toolchain::stdlib_dirs()).collect());
        let vars = Vars { intrinsics: CodeGen::intrinsic_names().collect(), ..Vars::default() };
        Ok(Program {
            codegen: RefCell::new(codegen),
            loader: RefCell::new(loader),
            macros: RefCell::default(),
            vars: Rc::new(RefCell::new(vars)),
            loaded: RefCell::default(),
            loading: RefCell::default(),
            project_root,
            source_dirs,
            error_place: RefCell::default(),
            codegen_source_file: RefCell::default(),
            forms: RefCell::default(),
            repl: RefCell::default(),
            runtime_namespace: RefCell::default(),
            runtime_file: RefCell::default(),
            left: RefCell::default(),
        })
    }

    /// Evaluate REPL input: each form in it is read, loaded and run in
    /// turn, in the namespace the REPL is in (`user` at first, as `ns` and
    /// `in-ns` leave it), and `each` gets its value. Stops at the first form
    /// that fails to compile or throws.
    pub fn eval(&self, source: &str, mut each: impl FnMut(&Owned)) -> Result<(), String> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().map_err(|e| {
            let (line, column) = lexer.location();
            diagnostic::reading(&format!("REPL:{line}:{column}"), Some(source), &e, (0, 0)).report
        })?;
        let (file, namespace) = {
            let mut repl = self.repl.borrow_mut();
            let scope = repl.get_or_insert_with(|| ReplScope {
                file: Rc::new(FileNamespace::new(USER_NAMESPACE)),
                namespace: NamespaceContext::new(USER_NAMESPACE),
            });
            (scope.file.clone(), scope.namespace.clone())
        };
        self.codegen.borrow_mut().set_namespace(namespace);
        self.codegen.borrow_mut().set_source_file("REPL");
        *self.codegen_source_file.borrow_mut() = "REPL".to_string();
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);
        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok(()),
                Err(e) => {
                    let form = reader.form_start();
                    let form = (form.line, form.column);
                    break Err(diagnostic::reading(&location("REPL", reader.location()), Some(source), &e, form).report);
                }
            };
            match self.eval_form(&form, &location("REPL", reader.form_start()), source, &file) {
                Ok(value) => each(&value),
                Err(e) => break Err(e),
            }
        };
        let namespace = self.codegen.borrow().get_namespace().clone();
        if let Some(scope) = self.repl.borrow_mut().as_mut() {
            scope.namespace = namespace;
        }
        result
    }

    /// Load and run one REPL form. A form that fails to compile leaves no
    /// trace: its code, the vars and macros it would define, the namespaces
    /// it began to load and the aliases it read are all forgotten, so the
    /// session goes on as before it. (A form that compiled and then threw
    /// has run, as in Clojure: what it did stays done.)
    fn eval_form(&self, form: &Form, at: &str, source: &str, file: &Rc<FileNamespace>) -> Result<Owned, String> {
        // Run what is pending first, so the form compiles into a module of
        // its own that a rollback can discard.
        self.flush()?;
        // The REPL is evaluating: *repl* is true, as in Clojure's.
        clorus_runtime::var::set_core_root("*repl*", clorus_runtime::value::Value::boolean(true));
        // Maps print with their keys' namespace lifted, as clojure.main's
        // REPL binds *print-namespace-maps*.
        clorus_runtime::var::set_core_root("*print-namespace-maps*", clorus_runtime::value::Value::boolean(true));
        file.observe(form);
        self.undoable(file, || self.load_form(Path::new("REPL"), at, form, file))
            .map_err(|e| self.locate(e, at, Some(source)).message())?;
        // Run it, keeping its value in *1 (or its exception in *e).
        let forms = self.take_pending_reported()?;
        let result = self.running(|| crate::load::run_forms_raw(&forms));
        unsafe { clorus_runtime::var::repl_result(result) };
        // The next form is read and compiled in the namespace *ns* is now,
        // whatever changed it (in-ns anywhere in the form), as Clojure's
        // REPL reads *ns* for each form.
        let now = clorus_runtime::namespace::current().name.clone();
        if now != self.codegen.borrow().get_namespace().current {
            self.switch_namespace(&now, file);
        }
        *self.runtime_namespace.borrow_mut() = Some(now);
        unsafe { crate::load::Owned::new(result) }.into_result()
    }

    /// Compile with `compile`; if it fails, forget all it did: its code,
    /// the vars and macros it would define, the namespaces it began to load
    /// and the aliases `file` read, so the program goes on as before it.
    /// Nothing may be pending (compiled and not run) when it starts.
    fn undoable(&self, file: &FileNamespace, compile: impl FnOnce() -> Result<(), LoadError>) -> Result<(), LoadError> {
        let checkpoint = self.codegen.borrow_mut().checkpoint()?;
        let file_before = FileNamespace::clone(file);
        let vars_before = self.vars.borrow().clone();
        let macros_before = self.macros.borrow().clone();
        let loaded_before = self.loaded.borrow().clone();
        let forms_before = self.forms.borrow().len();
        let runtime_namespace_before = self.runtime_namespace.borrow().clone();
        let loading_before = self.loading.borrow().len();
        let compiled = compile();
        if compiled.is_err() {
            self.codegen.borrow_mut().rollback(checkpoint);
            self.loader.borrow_mut().discard_pending();
            file.restore(&file_before);
            *self.vars.borrow_mut() = vars_before;
            *self.macros.borrow_mut() = macros_before;
            *self.loaded.borrow_mut() = loaded_before;
            self.forms.borrow_mut().truncate(forms_before);
            *self.runtime_namespace.borrow_mut() = runtime_namespace_before;
            self.loading.borrow_mut().truncate(loading_before);
        }
        compiled
    }

    /// `eval` and `load-string`: compile `input` in the namespace `*ns*`
    /// names, as it maps names now, and run it. Returns its value or the
    /// exception it raised, raw, for the compiled code that called `eval`;
    /// a form that does not compile raises a `:compile` error and leaves
    /// nothing behind. What it compiles is not one of the program's forms:
    /// a build does not compile it ahead of time.
    fn evaluate(&self, input: clorus_runtime::eval::Input) -> *mut Value {
        use clorus_runtime::error::{raise, Kind};
        let runtime = clorus_runtime::namespace::current();
        let mut namespace = NamespaceContext::new(&runtime.name);
        let file = Rc::new(FileNamespace::new(&runtime.name));
        for (alias, target) in runtime.aliases() {
            file.add_alias(&alias, &target);
            namespace.aliases.insert(alias, target);
        }
        for (name, target, var) in runtime.refers() {
            file.refer(&name, &target);
            let _ = namespace.register_import(name, target, var);
        }

        // The compiler's state is that of the code calling eval: compiling
        // here keeps it, as it was, for when that code goes on compiling.
        let saved_namespace = self.codegen.borrow().get_namespace().clone();
        let saved_file = std::mem::replace(&mut *self.codegen_source_file.borrow_mut(), EVAL_SOURCE.to_string());
        let saved_place = self.error_place.borrow_mut().take();
        let saved_runtime = self.runtime_namespace.borrow_mut().replace(runtime.name.clone());
        self.codegen.borrow_mut().set_namespace(namespace);
        self.codegen.borrow_mut().set_source_file(EVAL_SOURCE);

        let path = Path::new(EVAL_SOURCE);
        let eval_one = |form: &Form, at: &str| -> *mut Value {
            file.observe(form);
            let compiled = self.undoable(&file, || self.compile_form(path, at, form, &file, Record::No));
            if let Err(e) = compiled {
                self.codegen.borrow_mut().take_error_place();
                return e.raise();
            }
            match self.take_pending_reported() {
                Ok(forms) => self.running(|| crate::load::run_forms_raw(&forms)),
                Err(e) => raise(Kind::Compile, &e),
            }
        };
        let result = match input {
            clorus_runtime::eval::Input::Form(value) => match unsafe { forms::from_value(value) } {
                Ok(form) => eval_one(&form, EVAL_SOURCE),
                Err(e) => raise(Kind::Compile, &e),
            },
            clorus_runtime::eval::Input::Source(source) => self.evaluate_source(source, &file, eval_one),
            clorus_runtime::eval::Input::File(path) => self.evaluate_file(Path::new(path), &file),
            clorus_runtime::eval::Input::Lib(lib) => match self.lib_file(lib) {
                Ok(path) => self.evaluate_file(&path, &file),
                Err(message) => raise(Kind::Io, &message),
            },
        };

        self.codegen.borrow_mut().set_namespace(saved_namespace);
        self.codegen.borrow_mut().set_source_file(&saved_file);
        *self.codegen_source_file.borrow_mut() = saved_file;
        *self.error_place.borrow_mut() = saved_place;
        *self.runtime_namespace.borrow_mut() = saved_runtime;
        result
    }

    /// The file of the lib at `lib`, a path in the source paths without
    /// its extension (`/clojure/set`); a lib's path names its namespace.
    fn lib_file(&self, lib: &str) -> Result<PathBuf, String> {
        let lib = lib.trim_start_matches('/');
        let namespace = lib.replace('/', ".").replace('_', "-");
        crate::toolchain::resolve_namespace(&namespace, &self.project_root, &self.source_dirs)
            .map_err(|_| {
                let files: Vec<String> = clorus_syntax::source::EXTENSIONS.iter().map(|e| format!("{lib}.{e}")).collect();
                format!("Could not locate {} in the source paths", files.join(" or "))
            })
    }

    /// The libs a top-level `(load "a" "b")` of string literals loads, as
    /// `load` finds them: a path beginning with `/` is in the source paths,
    /// another in the directory of the namespace it is called in. None when
    /// `expr` is not one (`load` of computed paths loads when it runs).
    fn loaded_libs(&self, expr: &Expr, file: &FileNamespace) -> Option<Vec<String>> {
        let Expr::Call { func, args, .. } = expr else { return None };
        let namespace = file.namespace();
        let core = match func.as_str() {
            "clojure.core/load" => true,
            // Unless the namespace has a load of its own.
            "load" => {
                file.referred("load").is_none()
                    && !self.vars.borrow().by_namespace.get(&namespace).is_some_and(|names| names.contains("load"))
            }
            _ => false,
        };
        if !core || args.is_empty() {
            return None;
        }
        let directory = namespace.rsplit_once('.').map(|(dir, _)| dir.replace('.', "/").replace('-', "_"));
        args.iter()
            .map(|arg| match arg {
                Expr::String(path) if path.starts_with('/') => Some(path.clone()),
                Expr::String(path) => Some(match &directory {
                    Some(dir) => format!("/{dir}/{path}"),
                    None => format!("/{path}"),
                }),
                _ => None,
            })
            .collect()
    }

    /// `load-file` and `load`: the file at `path` loaded as requiring it
    /// loads one (its `ns` form, positions, `*file*`), compiled and run;
    /// what its last form evaluates to, or the exception it raised.
    /// `*ns*` and `*file*` are as they were after, as Clojure's `load`
    /// binds them while it loads.
    fn evaluate_file(&self, path: &Path, file: &FileNamespace) -> *mut Value {
        use clorus_runtime::error::{raise, Kind};
        if !path.is_file() {
            return raise(Kind::Io, &format!("{} (No such file or directory)", path.display()));
        }
        // Loading sets the roots of *ns* and *file*; they are as they were
        // after.
        let roots: Vec<(&str, *mut Value)> =
            ["*ns*", "*file*"].into_iter().map(|name| (name, clorus_runtime::var::core_root(name))).collect();
        let tracked_file = self.runtime_file.borrow().clone();
        let compiled = self.undoable(file, || self.load_path(path, None).map(|_| ()));
        let result = match compiled {
            Err(e) => {
                self.codegen.borrow_mut().take_error_place();
                e.raise()
            }
            Ok(()) => match self.take_pending_reported() {
                Ok(forms) => self.running(|| crate::load::run_forms_raw(&forms)),
                Err(e) => raise(Kind::Compile, &e),
            },
        };
        for (name, root) in roots {
            clorus_runtime::var::set_core_root(name, root);
            unsafe { clorus_release(root) };
        }
        *self.runtime_file.borrow_mut() = tracked_file;
        result
    }

    /// Every form of `source`, read as `file` maps names when it is read
    /// and evaluated by `eval_one`, in order: what the last evaluates to
    /// (nil when there is none), or the first exception.
    fn evaluate_source(&self, source: &str, file: &Rc<FileNamespace>, eval_one: impl Fn(&Form, &str) -> *mut Value) -> *mut Value {
        use clorus_runtime::error::{raise, Kind};
        let mut lexer = Lexer::new(source);
        let tokens = match lexer.tokenize() {
            Ok(tokens) => tokens,
            Err(e) => return raise(Kind::Read, &e),
        };
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);
        let mut result = Value::nil();
        loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => return result,
                Err(e) => {
                    unsafe { clorus_release(result) };
                    return raise(Kind::Read, &e);
                }
            };
            let at = location(EVAL_SOURCE, reader.form_start());
            unsafe { clorus_release(result) };
            result = eval_one(&form, &at);
            if unsafe { clorus_runtime::value::clorus_is_exception(result) } {
                // As Clojure's loader: what a form throws is wrapped in a
                // compiler error, whose cause it is (eval leaves it as is).
                return if unsafe { clorus_runtime::error::kind_of(result) } == Some(Kind::Compile) {
                    result
                } else {
                    unsafe { clorus_runtime::error::wrapping(Kind::Compile, result) }
                };
            }
        }
    }

    /// The namespace REPL input is evaluated in.
    pub fn repl_namespace(&self) -> String {
        self.repl.borrow().as_ref().map(|scope| scope.file.namespace()).unwrap_or_else(|| USER_NAMESPACE.to_string())
    }

    /// An error the top-level form at `form_at` (in `source`, or its file)
    /// raised, as a diagnostic: placed where the compiler found it, with
    /// the name likely meant when it is about a misspelt one.
    fn locate(&self, error: LoadError, form_at: &str, source: Option<&str>) -> LoadError {
        let found = self.codegen.borrow_mut().take_error_place();
        let place = self.error_place.borrow_mut().take().or(found);
        match error {
            LoadError::Here(message) => {
                let subject = place.as_ref().and_then(|p| p.subject.as_ref());
                let help = subject.and_then(|s| self.suggestion(s)).into_iter().collect();
                // A place in another file is shown from that file.
                let elsewhere = place.as_ref().and_then(|p| p.file.as_ref().map(|file| (file, p.pos)));
                match elsewhere {
                    Some((file, pos)) if file.as_str() != diagnostic::file_of(form_at) => {
                        let at = format!("{file}:{}:{}", pos.line, pos.column);
                        LoadError::At(diagnostic::compiling(&at, None, &message, place, help))
                    }
                    _ => LoadError::At(diagnostic::compiling(form_at, source, &message, place, help)),
                }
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
        let codegen = self.codegen.borrow();
        let namespace = codegen.get_namespace();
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
            // A namespace the alias could abbreviate; of those, one known
            // to define the name called (`s/upper-case`: clojure.string,
            // not clojure.set).
            let candidates: Vec<String> = crate::toolchain::available_namespaces(&self.project_root, &self.source_dirs)
                .into_iter()
                .filter(|ns| ns.rsplit('.').next().is_some_and(|last| last.starts_with(alias)))
                .collect();
            let defines = |ns: &&String| match vars.by_namespace.get(ns.as_str()) {
                Some(names) => names.contains(name),
                None => crate::toolchain::resolve_namespace(ns, &self.project_root, &self.source_dirs)
                    .is_ok_and(|path| source_defines(&path, ns, name)),
            };
            return candidates
                .iter()
                .find(defines)
                .or_else(|| candidates.first())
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
    pub fn enter_namespace(&self, namespace: &str) {
        let (context, file) = self
            .left
            .borrow_mut()
            .remove(namespace)
            .unwrap_or_else(|| (NamespaceContext::new(namespace), FileNamespace::new(namespace)));
        *self.repl.borrow_mut() = Some(ReplScope { file: Rc::new(file), namespace: context });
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
            .chain(self.macros.borrow().iter().filter_map(|name| name.rsplit_once('/').map(|(_, short)| short.to_string())))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Load the startup stdlib into the core namespace. What loading it
    /// gives is cached (see `stdlib_cache`): a later run with the same
    /// sources and the same compiler compiles the forms it recorded instead
    /// of reading and expanding the sources again.
    pub fn load_stdlib(&self) -> Result<(), String> {
        // Named the same in every project (see `set_generated_symbol_prefix`).
        let project = self.codegen.borrow_mut().set_generated_symbol_prefix(Self::STDLIB_SYMBOL_PREFIX);
        let loaded = self.load_stdlib_sources();
        self.codegen.borrow_mut().set_generated_symbol_prefix(&project);
        loaded
    }

    /// What the standard library's generated symbols are named with.
    const STDLIB_SYMBOL_PREFIX: &'static str = "stdlib";

    fn load_stdlib_sources(&self) -> Result<(), String> {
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

        let first = self.forms.borrow().len();
        let start = LoadStart::of(&self.loader.borrow());
        for (relative, (path, _)) in crate::toolchain::STARTUP_STDLIB.iter().zip(&sources) {
            // Each in the namespace its path names (clojure/core.clrs is
            // clojure.core).
            let namespace = crate::toolchain::namespace_of_stdlib_file(relative);
            self.load_path(path, Some(&namespace)).map_err(LoadError::message)?;
            self.loaded.borrow_mut().insert(namespace);
        }
        // Its last forms in a module of their own, not the program's, so its
        // modules end where it does and a snapshot of them can be taken.
        self.flush()?;
        if let Some((dir, key)) = &cache {
            // A cache that cannot be written leaves every run to load the
            // sources, as without one.
            let _ = stdlib_cache::write(dir, key, &self.loaded_stdlib(first, start));
        }
        Ok(())
    }

    /// What loading the standard library gave, its forms from `first` on,
    /// the loader's state when it began being `start`.
    fn loaded_stdlib(&self, first: usize, start: LoadStart) -> stdlib_cache::LoadedStdlib {
        let forms = &self.forms.borrow_mut()[first..];
        let module_ends = start.module_ends(&self.loader.borrow(), forms.len());
        // Only for modules whose ends were recorded: a load whose ends
        // could not be is repeated without them, into other modules.
        let module_keys = match module_ends.is_empty() {
            true => Vec::new(),
            false => start.module_keys(&self.loader.borrow()),
        };
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        for form in forms {
            if files.iter().all(|(path, _)| *path != form.origin) {
                let text = std::fs::read_to_string(&form.origin).unwrap_or_default();
                files.push((form.origin.clone(), stdlib_cache::content_hash(&text)));
            }
        }
        // What the compiler knows now, after its last module: only when
        // every module was keyed, with none of its forms pending, and the
        // compiler is between forms (see `CodeGen::snapshot`).
        let ended = module_ends.last() == Some(&forms.len());
        let snapshot = (ended && module_keys.len() == module_ends.len())
            .then(|| self.codegen.borrow().snapshot().ok())
            .flatten()
            .map(|compiler| stdlib_cache::StdlibSnapshot {
                modules: module_keys.len(),
                forms: self.loader.borrow().module_forms()[start.modules..start.modules + module_keys.len()].to_vec(),
                compiler,
            });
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
            macros: self.macros.borrow().clone(),
            vars: vars.by_namespace.clone(),
            private: vars.private.clone(),
            loaded: self.loaded.borrow().clone(),
            runtime_namespace: self.runtime_namespace.borrow().clone(),
            files,
            module_ends,
            module_keys,
            next_gensym_ids: (clorus_syntax::reader::next_gensym_id(), clorus_runtime::value::next_gensym_id()),
            snapshot,
        }
    }

    /// Load the standard library from what a run before recorded: each
    /// form compiled in the namespace it was compiled in then.
    fn load_cached_stdlib(&self, mut stdlib: stdlib_cache::LoadedStdlib) -> Result<(), String> {
        let recorded = stdlib.module_keys.len();
        // The modules a snapshot covers, when all their machine code is
        // still cached, are added from it and their forms run; the rest are
        // compiled as usual.
        let checks = self.loader.borrow().checks_keys();
        // One that does not match its entry is not used.
        let snapshot = stdlib.snapshot.take().filter(|snapshot| {
            snapshot.modules > 0 && snapshot.modules <= stdlib.module_keys.len() && snapshot.forms.len() == snapshot.modules
        });
        let restored = match snapshot {
            Some(snapshot) => {
                // All of its machine code read before anything is restored,
                // so a load that cannot have it compiles instead.
                let objects = self.loader.borrow().read_objects(&stdlib.module_keys[..snapshot.modules]);
                match objects {
                    Some(objects) => {
                        if checks {
                            eprintln!("clorus: the standard library restored from its snapshot");
                        }
                        self.restore_stdlib_snapshot(snapshot, &stdlib.module_keys, objects)?
                    }
                    None => {
                        if checks {
                            eprintln!("clorus: the standard library's machine code is not all cached; compiling it");
                        }
                        0
                    }
                }
            }
            None => 0,
        };
        let (forms, module_keys, module_ends) = match restored {
            0 => (stdlib.forms, stdlib.module_keys, stdlib.module_ends),
            modules => {
                let covered = stdlib.module_ends[modules - 1];
                let mut forms = stdlib.forms;
                let rest = forms.split_off(covered);
                for form in forms {
                    self.forms.borrow_mut().push(LoadedForm {
                        origin: form.origin,
                        location: form.location,
                        namespace: form.namespace,
                        expr: form.expr,
                    });
                }
                let ends = stdlib.module_ends[modules..].iter().map(|end| end - covered).collect();
                (rest, stdlib.module_keys[modules..].to_vec(), ends)
            }
        };
        self.loader.borrow_mut().expect_keys(module_keys);
        let loaded = self.load_cached_stdlib_forms(forms, &module_ends);
        let unused = self.loader.borrow_mut().expect_keys(Vec::new());
        loaded?;
        // Checking keys checks that there were keys to check, all used.
        if self.loader.borrow().checks_keys() && (recorded == 0 || unused > 0) {
            eprintln!("clorus: the standard library's cache recorded {recorded} object keys, {unused} not used");
        }
        self.macros.borrow_mut().extend(stdlib.macros);
        let mut vars = self.vars.borrow_mut();
        for (namespace, names) in stdlib.vars {
            vars.by_namespace.entry(namespace).or_default().extend(names);
        }
        vars.private.extend(stdlib.private);
        drop(vars);
        self.loaded.borrow_mut().extend(stdlib.loaded);
        *self.runtime_namespace.borrow_mut() = stdlib.runtime_namespace;
        let (read, called) = stdlib.next_gensym_ids;
        clorus_syntax::reader::skip_gensym_ids_to(read);
        clorus_runtime::value::skip_gensym_ids_to(called);
        Ok(())
    }

    /// Restore the compiler from `snapshot` and add the modules it covers
    /// from their cached machine code, running their forms in order, as
    /// loading them did. How many modules it covered.
    fn restore_stdlib_snapshot(
        &self,
        snapshot: stdlib_cache::StdlibSnapshot,
        keys: &[crate::load::ModuleKey],
        objects: Vec<crate::load::CachedObject>,
    ) -> Result<usize, String> {
        {
            let mut codegen = self.codegen.borrow_mut();
            let namespace = codegen.get_namespace().clone();
            codegen.restore(snapshot.compiler)?;
            codegen.set_namespace(namespace);
        }
        for ((key, object), names) in keys.iter().zip(objects).zip(&snapshot.forms) {
            let forms = self.loader.borrow_mut().add_cached_module(key, object, names)?;
            self.running(|| crate::load::run_forms(&forms))?;
        }
        Ok(snapshot.modules)
    }

    /// The cached standard library's forms loaded, its modules ending after
    /// `module_ends` of them.
    fn load_cached_stdlib_forms(&self, forms: Vec<stdlib_cache::CachedForm>, module_ends: &[usize]) -> Result<(), String> {
        let saved = self.codegen.borrow().get_namespace().clone();
        let start = self.loader.borrow().forms_loaded();
        let mut ends = module_ends.iter().peekable();
        for form in forms {
            self.codegen.borrow_mut().set_namespace(form.namespace.clone());
            self.codegen.borrow_mut().set_source_file(crate::diagnostic::file_of(&form.location));
            let loaded = self.loader.borrow_mut().load(&mut self.codegen.borrow_mut(), &form.expr);
            if let Err(e) = loaded {
                self.codegen.borrow_mut().set_namespace(saved);
                let e = self.locate(LoadError::Here(e), &form.location, None).message();
                return Err(e);
            }
            self.forms.borrow_mut().push(LoadedForm {
                origin: form.origin,
                location: form.location,
                namespace: form.namespace,
                expr: form.expr,
            });
            // A module ends where the load from source ended one, so each
            // is the module it was then, and reuses its machine code.
            let loaded = self.loader.borrow().forms_loaded() - start;
            if ends.next_if(|&&end| end == loaded).is_some()
                && let Err(e) = self.flush()
            {
                self.codegen.borrow_mut().set_namespace(saved);
                return Err(e);
            }
        }
        self.codegen.borrow_mut().set_namespace(saved);
        Ok(())
    }

    /// Load a program's file, after the namespaces it requires. Returns the
    /// namespace the file is in.
    pub fn load_file(&self, path: &Path) -> Result<String, String> {
        let namespace = self.load_path(path, None).map_err(LoadError::message)?;
        // As in Clojure, the program runs (`-main`) in `user`, and `*file*`
        // names a file only while it loads.
        self.set_runtime_namespace(path, USER_NAMESPACE, Record::Yes)?;
        self.set_runtime_file(path, EVAL_SOURCE)?;
        Ok(namespace)
    }

    /// Make `*ns*` name `namespace` when the code loaded so far has run, as
    /// Clojure's loading sets it to the namespace each form is read in.
    fn set_runtime_namespace(&self, path: &Path, namespace: &str, record: Record) -> Result<(), String> {
        if self.runtime_namespace.borrow().as_deref() == Some(namespace) {
            return Ok(());
        }
        self.load_core_call(path, "__clorus_set_ns", namespace, record)?;
        *self.runtime_namespace.borrow_mut() = Some(namespace.to_string());
        Ok(())
    }

    /// Set `*file*` to `shown` (the file being loaded, as errors show it)
    /// where the code loaded so far has run, as Clojure binds it while it
    /// loads a file: macros that run while it loads see it too.
    fn set_runtime_file(&self, path: &Path, shown: &str) -> Result<(), String> {
        if self.runtime_file.borrow().as_deref() == Some(shown) {
            return Ok(());
        }
        self.load_core_call(path, "__clorus_set_file", shown, Record::Yes)?;
        *self.runtime_file.borrow_mut() = Some(shown.to_string());
        Ok(())
    }

    /// Load `(function argument)`, a call of a core function on a string,
    /// as one of `path`'s forms (one of the program's forms, as `record`
    /// says).
    fn load_core_call(&self, path: &Path, function: &str, argument: &str, record: Record) -> Result<(), String> {
        let expr = Expr::Call {
            func: function.to_string(),
            args: vec![Expr::String(argument.to_string())],
            pos: Pos::NONE,
        };
        let saved = self.codegen.borrow().get_namespace().clone();
        self.codegen.borrow_mut().set_namespace(NamespaceContext::new(CORE_NAMESPACE));
        let loaded = self.loader.borrow_mut().load(&mut self.codegen.borrow_mut(), &expr);
        let compiled_in = self.codegen.borrow().get_namespace().clone();
        self.codegen.borrow_mut().set_namespace(saved);
        loaded?;
        if record == Record::Yes {
            self.forms.borrow_mut().push(LoadedForm {
                origin: path.to_path_buf(),
                location: path.display().to_string(),
                namespace: compiled_in,
                expr,
            });
        }
        Ok(())
    }

    /// As Clojure's `def`: the var a top-level form defines has the place
    /// it is defined in its metadata, `:line`, `:column` and `:file` (the
    /// file as errors show it; `NO_SOURCE_PATH` for the REPL and `eval`),
    /// unless the form gives them itself.
    ///
    /// Defs in a top-level `do` (as macros such as `deftest` expand to) are
    /// top-level too, as Clojure compiles a top-level `do` form by form.
    fn add_position_metadata(&self, expr: &mut Expr, pos: Pos) {
        let metadata = match expr {
            Expr::Def { metadata, .. } | Expr::Defn { metadata, .. } | Expr::DefnMulti { metadata, .. } => metadata,
            Expr::Do { exprs } => {
                for expr in exprs {
                    self.add_position_metadata(expr, pos);
                }
                return;
            }
            _ => return,
        };
        if pos.line == 0 {
            return;
        }
        let file = match self.codegen_source_file.borrow().as_str() {
            "" | "REPL" => EVAL_SOURCE.to_string(),
            file => file.to_string(),
        };
        let entries = metadata.get_or_insert_with(Vec::new);
        for (key, value) in [
            ("line", Expr::Long(i64::from(pos.line))),
            ("column", Expr::Long(i64::from(pos.column))),
            ("file", Expr::String(file)),
        ] {
            let key = Expr::Keyword(key.to_string());
            if !entries.iter().any(|(k, _)| *k == key) {
                entries.push((key, value));
            }
        }
    }

    /// The forms loaded so far, in load order.
    pub fn forms(&self) -> std::cell::Ref<'_, Vec<LoadedForm>> {
        self.forms.borrow()
    }

    /// Run the forms compiled since the last flush, in order, with nothing
    /// of the program borrowed (see `Program`). Returns what the last one
    /// evaluates to; an exception nothing caught ends the run, as in Clojure.
    pub fn flush(&self) -> Result<Owned, String> {
        let forms = self.take_pending_reported()?;
        self.running(|| crate::load::run_forms(&forms))
    }

    /// Flush, leaving an error for the caller to place (`locate`): a macro
    /// about to run, inside the form being loaded. The Rust adapters the
    /// forms call are bound when first called (see `load::Binding`), so a
    /// file whose forms call none as they load builds the bridge once,
    /// when it has loaded, not once for every form a macro expands; one
    /// that cannot be built is the load's error, as it is at any flush.
    fn flush_unplaced(&self) -> Result<Owned, String> {
        let forms = {
            let mut codegen = self.codegen.borrow_mut();
            self.loader.borrow_mut().take_pending_binding(&mut codegen, crate::load::Binding::AtFirstCall)?
        };
        crate::load::take_unbound();
        let result = self.running(|| crate::load::run_forms(&forms));
        match crate::load::take_unbound() {
            Some(why) => Err(why),
            None => result,
        }
    }

    fn take_pending(&self) -> Result<Vec<crate::load::Form>, String> {
        let mut codegen = self.codegen.borrow_mut();
        self.loader.borrow_mut().take_pending(&mut codegen)
    }

    /// `take_pending`, its error as reported: marked where the compiler
    /// found it, when it knows the file (a Rust call the bridge could not
    /// build, made in code compiled earlier).
    fn take_pending_reported(&self) -> Result<Vec<crate::load::Form>, String> {
        self.take_pending().map_err(|message| {
            let place = self.codegen.borrow_mut().take_error_place();
            match place {
                Some(place) if place.file.is_some() => {
                    let file = place.file.clone().expect("just checked");
                    let at = format!("{file}:{}:{}", place.pos.line, place.pos.column);
                    diagnostic::compiling(&at, None, &message, Some(place), Vec::new()).report
                }
                _ => message,
            }
        })
    }

    /// Run `code`, which runs compiled code, as this thread's running
    /// program: code it runs can `eval` through it.
    fn running<R>(&self, code: impl FnOnce() -> R) -> R {
        clorus_runtime::eval::install(evaluate);
        struct Restore(*const ());
        impl Drop for Restore {
            fn drop(&mut self) {
                RUNNING.with(|running| running.set(self.0));
            }
        }
        let _restore = Restore(RUNNING.with(|running| running.replace(self as *const Program as *const ())));
        code()
    }

    /// Flush, then call the compiled function `symbol` (the entry point, a
    /// package's initializer) with `call`, choosing `F` to match its
    /// signature.
    pub fn run<F: Copy, R>(&self, symbol: &str, call: impl FnOnce(F) -> R) -> Result<R, String> {
        self.flush()?;
        let function = self.loader.borrow().function::<F>(symbol)?;
        Ok(self.running(|| call(function)))
    }

    /// Load `path`. With `namespace`, its forms load into that namespace
    /// whatever its `ns` form says. Returns the namespace the file ends in.
    fn load_path(&self, path: &Path, namespace: Option<&str>) -> Result<String, LoadError> {
        let initial = namespace.unwrap_or(USER_NAMESPACE);
        let file = Rc::new(FileNamespace::new(initial));
        let (ended, context) = self.load_source(path, NamespaceContext::new(initial), file.clone(), namespace.is_some())?;
        // The load leaves the namespace it ended in, as `in-ns` leaves one:
        // entering it again (the REPL, `in-ns`) finds its aliases, refers
        // and Rust imports as the file left them.
        self.left.borrow_mut().insert(ended.clone(), (context, FileNamespace::clone(&file)));
        Ok(ended)
    }

    /// `(load "lib")` at the top level, as Clojure's `load` evaluates the
    /// file's forms before the next is compiled: the file at `path`,
    /// compiled now in the namespace the form is in, read as `file` reads
    /// it (`load` binds `*ns*`). What it adds to that namespace stays.
    fn load_inline(&self, path: &Path, file: &FileNamespace) -> Result<(), LoadError> {
        let start = self.codegen.borrow().get_namespace().clone();
        let reading = Rc::new(FileNamespace::clone(file));
        let (ended, context) = self.load_source(path, start.clone(), reading.clone(), false)?;
        if ended == start.current {
            self.codegen.borrow_mut().set_namespace(context);
            file.restore(&reading);
        }
        Ok(())
    }

    /// The forms of the file at `path`, compiled starting in `context`
    /// and read as `file` maps names, skipping its `ns` form when
    /// `skip_ns`. Returns the namespace it ends in, and the compiler's
    /// state of that namespace then; the compiler's own is as it was.
    fn load_source(
        &self,
        path: &Path,
        context: NamespaceContext,
        file: Rc<FileNamespace>,
        skip_ns: bool,
    ) -> Result<(String, NamespaceContext), LoadError> {
        let shown = self.shown_path(path);
        let source = std::fs::read_to_string(path).map_err(|e| format!("Failed to read {shown}: {e}"))?;
        let mut lexer = Lexer::new(&source);
        let tokens = lexer.tokenize().map_err(|e| {
            let (line, column) = lexer.location();
            LoadError::At(diagnostic::reading(&format!("{shown}:{line}:{column}"), Some(&source), &e, (0, 0)))
        })?;

        let saved = self.codegen.borrow().get_namespace().clone();
        let saved_file = std::mem::replace(&mut *self.codegen_source_file.borrow_mut(), shown.clone());
        self.codegen.borrow_mut().set_source_file(&shown);
        self.codegen.borrow_mut().set_namespace(context);
        let resolver = Qualifier { file: file.clone(), vars: self.vars.clone() };
        let mut reader = Reader::new(tokens, &resolver);

        let result = loop {
            let form = match reader.read_top() {
                Ok(Some(form)) => form,
                Ok(None) => break Ok((file.namespace(), self.codegen.borrow().get_namespace().clone())),
                Err(e) => {
                    let form = reader.form_start();
                    let at = location(&shown, reader.location());
                    break Err(LoadError::At(diagnostic::reading(&at, Some(&source), &e, (form.line, form.column))));
                }
            };
            // A file loaded in its namespace already (the startup stdlib)
            // skips its `ns`, but not what it records of the namespace.
            let form = if skip_ns && is_ns_form(&form) { startup_ns_form(&form) } else { form };
            file.observe(&form);
            let at = location(&shown, reader.form_start());
            if let Err(e) = self.set_runtime_file(path, &shown) {
                break Err(self.locate(LoadError::Here(e), &at, Some(&source)));
            }
            if let Err(e) = self.load_form(path, &at, &form, &file) {
                break Err(self.locate(e, &at, Some(&source)));
            }
        };
        self.codegen.borrow_mut().set_namespace(saved);
        self.codegen.borrow_mut().set_source_file(&saved_file);
        *self.codegen_source_file.borrow_mut() = saved_file;
        result
    }

    fn load_form(&self, path: &Path, at: &str, form: &Form, file: &FileNamespace) -> Result<(), LoadError> {
        self.compile_form(path, at, form, file, Record::Yes)
    }

    /// Compile `form`, adding it to the forms that run at the next flush,
    /// and, as `record` says, to the program's forms (those a build
    /// compiles ahead of time).
    fn compile_form(&self, path: &Path, at: &str, form: &Form, file: &FileNamespace, record: Record) -> Result<(), LoadError> {
        if let Some(forms) = ns_forms(form) {
            for part in &forms {
                self.compile_form(path, at, part, file, record)?;
            }
            return Ok(());
        }
        // Code compiled with no position of its own (what a type definition
        // expands to) is at the form, for errors placed where it is.
        self.codegen.borrow_mut().set_form_position(crate::diagnostic::position_of(at));
        // Class names resolve in the namespace the form compiles in.
        clorus_syntax::classes::set_namespace(&self.codegen.borrow().get_namespace().current);
        let mut host = MacroHost { program: self, file };
        let expanded = macroexpand::expand_all(form, &mut host)?;
        let (expanded, defined_macro) = defmacro_as_function(expanded, &file.namespace());
        if let Some(namespace) = in_ns_target(&expanded) {
            self.switch_namespace(&namespace, file);
        }
        if let Err(refused) = self.check_private_access(&expanded, Pos::NONE, file) {
            let (message, place) = *refused;
            *self.error_place.borrow_mut() = Some(place);
            return Err(LoadError::Here(message));
        }

        let mut tokens = Vec::new();
        expanded.to_tokens(&mut tokens);
        tokens.push(Token::Eof(Span::dummy()));
        let context = self.codegen.borrow().get_namespace().clone();
        let mut parser = Parser::in_namespace(tokens, &context.current, context.aliases);
        let exprs = parser.parse().map_err(|e| {
            // At the form that is wrong, when the parser knows it; else the
            // form as macros expanded it, when they changed it.
            if let Some(pos) = parser.error_at() {
                *self.error_place.borrow_mut() = Some(ErrorPlace { pos, subject: None, file: None });
            }
            // The parameter lists defn records are not part of what the
            // macros made of it.
            let shown = macroexpand::without_arglists(&expanded);
            if shown == *form { e } else { format!("{e}, in its expansion {shown}") }
        })?;
        for mut expr in exprs {
            for module in required_namespaces(&expr) {
                self.require(&module)?;
            }
            // A top-level load compiles its files here, in order; the call
            // is then the nil load returns.
            if let Some(libs) = self.loaded_libs(&expr, file) {
                for lib in libs {
                    let lib_path = self.lib_file(&lib).map_err(LoadError::Here)?;
                    self.load_inline(&lib_path, file)?;
                }
                expr = Expr::Nil;
            }
            self.refer_all(&mut expr, file);
            let defining: Vec<String> = defined_names(&expr).into_iter().map(|(name, _)| name).collect();
            self.replace_referred(&defining, file);
            self.import_classes(&expr, &defining).map_err(LoadError::Here)?;
            // A namespace an `ns` form makes is loaded, as Clojure's `ns`
            // adds it to *loaded-libs*: requiring it does not look for a file.
            if let Expr::Ns { name, .. } = &expr {
                self.loaded.borrow_mut().insert(name.clone());
            }
            let mut expr = clorus_syntax::destructure::lower(expr);
            self.add_position_metadata(&mut expr, form.pos());
            {
                let namespace = self.codegen.borrow().get_namespace().current.clone();
                let mut vars = self.vars.borrow_mut();
                for (name, private) in defined_names(&expr) {
                    if private {
                        vars.private.insert(format!("{namespace}/{name}"));
                    }
                    vars.by_namespace.entry(namespace.clone()).or_default().insert(name);
                }
            }
            let current = self.codegen.borrow().get_namespace().current.clone();
            self.set_runtime_namespace(path, &current, record)?;
            let namespace = self.codegen.borrow().get_namespace().clone();
            let loaded = self.loader.borrow_mut().load(&mut self.codegen.borrow_mut(), &expr);
            loaded?;
            if record == Record::Yes {
                self.forms.borrow_mut().push(LoadedForm { origin: path.to_path_buf(), location: at.to_string(), namespace, expr });
            }
        }
        if let Some(name) = defined_macro {
            self.macros.borrow_mut().insert(name);
        }
        Ok(())
    }

    /// A top-level `(in-ns 'name)`: the forms after it compile, and are
    /// read, in `name`, as Clojure's compiler reads `*ns*` for each form.
    /// The namespace it leaves is kept as the compiler and the reader knew
    /// it, to go back to.
    fn switch_namespace(&self, namespace: &str, file: &FileNamespace) {
        let leaving = self.codegen.borrow().get_namespace().clone();
        if leaving.current == namespace {
            return;
        }
        let mut left = self.left.borrow_mut();
        let entering = left
            .remove(namespace)
            .unwrap_or_else(|| (NamespaceContext::new(namespace), FileNamespace::new(namespace)));
        left.insert(leaving.current.clone(), (leaving, FileNamespace::clone(file)));
        self.codegen.borrow_mut().set_namespace(entering.0);
        file.restore(&entering.1);
    }

    /// Clojure's rule that code reaches another namespace's private var
    /// only through the var itself (`#'ns/name`): a qualified symbol naming
    /// one anywhere else in `form` (fully expanded) is an error.
    /// `at` is the position of the list `form` is in, where an error
    /// about a symbol in it is placed.
    fn check_private_access(&self, form: &Form, at: Pos, file: &FileNamespace) -> Result<(), Box<(String, ErrorPlace)>> {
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
                    let place = ErrorPlace { pos: at, subject: Some(subject), file: None };
                    return Err(Box::new((format!("var: #'{namespace}/{name} is not public"), place)));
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
    /// What a form does to the namespace's imports as it compiles, so the
    /// forms after it see them, as Clojure's import does: `(import ...)`
    /// imports each class it names, which must exist, and a record or
    /// type is imported into the namespace defining it.
    fn import_classes(&self, expr: &Expr, defining: &[String]) -> Result<(), String> {
        let namespace = self.codegen.borrow().get_namespace().current.clone();
        match expr {
            Expr::Defrecord { name, .. } | Expr::Deftype { name, .. } => {
                clorus_syntax::classes::import(&namespace, &format!("{namespace}.{name}"))?;
            }
            // A top-level do's forms are top-level forms (definterface's).
            Expr::Do { exprs } => {
                for expr in exprs {
                    self.import_classes(expr, defining)?;
                }
            }
            Expr::Call { func, args, pos } if func.strip_prefix("clojure.core/").unwrap_or(func) == "__clorus_import" => {
                let [Expr::Vector(names)] = args.as_slice() else { return Ok(()) };
                for name in names {
                    let Expr::String(qualified) = name else { continue };
                    let imported = self
                        .check_type_class(qualified, &namespace, defining)
                        .and_then(|()| clorus_syntax::classes::import(&namespace, qualified));
                    if let Err(message) = imported {
                        // At the import, which a :import clause is.
                        *self.error_place.borrow_mut() = Some(ErrorPlace { pos: *pos, subject: None, file: None });
                        return Err(message);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// That `qualified`, when it is not a host class, names a record or
    /// type a loaded namespace defines (`my_app.geo.Point`), as Clojure
    /// finds a class only once the namespace defining it is loaded.
    /// A class the form being compiled defines (in `namespace`, the names
    /// `defining`) is one too.
    fn check_type_class(&self, qualified: &str, namespace: &str, defining: &[String]) -> Result<(), String> {
        let Some((package, name)) = qualified.rsplit_once('.') else { return Ok(()) };
        if clorus_syntax::classes::is_host_package(package) {
            return Ok(());
        }
        if package == namespace.replace('-', "_") && defining.iter().any(|defined| defined == name) {
            return Ok(());
        }
        let vars = self.vars.borrow();
        let defines = |namespace: &str| vars.by_namespace.get(namespace).is_some_and(|names| names.contains(name));
        if defines(package) || defines(&package.replace('_', "-")) {
            Ok(())
        } else {
            Err(format!("No such class: {qualified}"))
        }
    }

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

    /// A def of a name `file` refers from another namespace (not
    /// clojure.core, whose names a namespace's own defs shadow) makes the
    /// name this namespace's own var from then on, as Clojure's does, for
    /// the code compiled after it. (The runtime's intern gives Clojure's
    /// warning, when the def runs.)
    fn replace_referred(&self, defining: &[String], file: &FileNamespace) {
        let namespace = file.namespace();
        for name in defining {
            if file.referred(name).is_some_and(|from| from != namespace && from != CORE_NAMESPACE) {
                self.codegen.borrow_mut().get_namespace_mut().imports.remove(name);
                file.unrefer(name);
            }
        }
    }

    /// `path` as messages show it: relative to the project, or to the
    /// standard library's directory (`clojure/core.clrs`), when it is in one.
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
    fn require(&self, namespace: &str) -> Result<(), LoadError> {
        if self.loaded.borrow().contains(namespace)
            || self.loading.borrow().iter().any(|n| n == namespace)
        {
            return Ok(());
        }
        let path = crate::toolchain::resolve_namespace(namespace, &self.project_root, &self.source_dirs)?;
        self.loading.borrow_mut().push(namespace.to_string());
        let result = self.load_path(&path, None);
        self.loading.borrow_mut().pop();
        let loaded_as = result?;
        // As Clojure's: the file a namespace is found at must define it, or
        // the namespace does not exist (and an alias of it names nothing).
        if loaded_as != namespace {
            let declared_path = loaded_as.replace('.', "/").replace('-', "_");
            return Err(LoadError::Here(format!(
                "No namespace: {namespace} found: {} declares (ns {loaded_as}). A file declares the \
                 namespace its path names: declare (ns {namespace}) in it, or move it to \
                 {declared_path}.{} under a source directory and require {loaded_as}",
                self.shown_path(&path),
                path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| clorus_syntax::source::EXTENSION.into()),
            )));
        }
        self.loaded.borrow_mut().insert(namespace.to_string());
        Ok(())
    }
}

/// Runs macros for the expander: each is a function loaded into the session.
struct MacroHost<'a, 'ctx> {
    program: &'a Program<'ctx>,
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
        let macros = self.program.macros.borrow();
        candidates.into_iter().find(|name| macros.contains(name))
    }

    fn expand(&mut self, name: &str, form: &Form, args: &[Form], locals: Option<&[String]>) -> Result<Form, String> {
        // The macro, and what it uses, run before it can.
        self.program.flush_unplaced()?;
        let (namespace, short) = name.rsplit_once('/').expect("macro names are qualified");
        let symbol = self.program.codegen.borrow().var_symbol(namespace, short);
        let function = symbol
            .and_then(|symbol| self.program.loader.borrow().global_value(&symbol))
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
        let result = self
            .program
            .running(|| unsafe { clorus_runtime::function::clorus_function_call(function, values.as_ptr(), values.len() as i32) });
        for value in values {
            unsafe { clorus_release(value) };
        }

        let expansion = if unsafe { clorus_runtime::value::clorus_is_exception(result) } {
            // What the macro said, at its call, as Clojure reports a
            // macroexpansion's error; an exception saying nothing, printed.
            let payload = unsafe { clorus_runtime::value::clorus_exception_payload(result) };
            let message = unsafe { clorus_runtime::error::field(payload, "message") };
            // SAFETY: `message` is a live value, retained above.
            let said = if unsafe { clorus_runtime::value::tag_of(message) } == clorus_runtime::value::ValueTag::String {
                unsafe { (*message).as_string().to_string() }
            } else {
                format!("threw {}", unsafe { crate::load::printed(payload) })
            };
            unsafe { clorus_release(message) };
            if form.pos().is_known() {
                *self.program.error_place.borrow_mut() = Some(ErrorPlace { pos: form.pos(), subject: None, file: None });
            }
            Err(format!("{said} (expanding {name})"))
        } else {
            unsafe { forms::from_value(result) }.map_err(|e| format!("{e} (expanding {name})"))
        };
        unsafe { clorus_release(result) };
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

/// The vars a top-level form defines by name, and whether each is
/// private: a def's, or those of the defs in a top-level `do` (what a
/// record, type or protocol becomes).
fn defined_names(expr: &Expr) -> Vec<(String, bool)> {
    match expr {
        Expr::Def { name, metadata, .. } | Expr::Defn { name, metadata, .. } | Expr::DefnMulti { name, metadata, .. } => {
            let private = metadata.iter().flatten().any(|(key, value)| {
                *key == Expr::Keyword("private".into()) && !matches!(value, Expr::Bool(false) | Expr::Nil)
            });
            vec![(name.clone(), private)]
        }
        Expr::Do { exprs } => exprs.iter().flat_map(defined_names).collect(),
        _ => Vec::new(),
    }
}

/// An `ns` form as the forms it stands for, as Clojure's `ns` macro
/// expands: the namespace with its :require, :use and :rust clauses (the
/// `ns` the compiler knows), then the setting of its metadata (see
/// `ns_metadata`), then each :refer-clojure, :import and :load clause as
/// the call it is. :gen-class changes nothing (Clojure's only matters when
/// AOT-compiling a Java class). None when the form needs no splitting.
fn ns_forms(form: &Form) -> Option<Vec<Form>> {
    let Form::List(items, pos) = form else { return None };
    if !matches!(items.first(), Some(Form::Symbol(head)) if head == "ns" || head == "clojure.core/ns") {
        return None;
    }
    let (head, name) = (items.first()?, items.get(1)?);
    // Metadata on the name, a docstring and an attribute map are the
    // namespace's metadata, which a form of its own sets.
    let mut changed = matches!(name, Form::Meta { .. });
    let mut ns = vec![head.clone(), clorus_syntax::reader::without_meta(name).clone()];
    let mut after: Vec<Form> = ns_metadata(form).into_iter().collect();
    for item in &items[2..] {
        let clause = match item {
            Form::List(clause, at) => match clause.first() {
                Some(Form::Keyword(keyword)) => Some((keyword.as_str(), &clause[1..], *at)),
                _ => None,
            },
            _ => None,
        };
        match (item, clause) {
            (Form::String(_) | Form::Map(_), _) => changed = true,
            // Each at its clause, for errors to point at.
            (_, Some((keyword @ ("refer-clojure" | "import" | "load"), args, at))) => {
                // Each argument quoted, as Clojure's ns writes the call:
                // (:refer-clojure :exclude (deftype)) excludes, not calls.
                let mut call = vec![Form::Symbol(format!("clojure.core/{keyword}"))];
                call.extend(args.iter().map(|arg| Form::List(vec![Form::Symbol("quote".into()), arg.clone()], arg.pos())));
                after.push(Form::List(call, at));
                changed = true;
            }
            (_, Some(("gen-class", _, _))) => changed = true,
            _ => ns.push(item.clone()),
        }
    }
    changed.then(|| std::iter::once(Form::List(ns, *pos)).chain(after).collect())
}

/// What the `ns` form of a file loaded at startup does: the lib is loaded
/// (clojure.core is not a lib, as Clojure's `*loaded-libs*` does not have
/// it), and the namespace has its metadata. The namespace itself is made
/// before the file is loaded.
fn startup_ns_form(form: &Form) -> Form {
    let mut forms = vec![Form::Symbol("do".into())];
    if let Form::List(items, _) = form
        && let Some(Form::Symbol(name)) = items.get(1).map(clorus_syntax::reader::without_meta)
        && name != CORE_NAMESPACE
    {
        forms.push(Form::List(vec![Form::Symbol("__clorus_lib_loaded".into()), Form::String(name.clone())], form.pos()));
    }
    forms.extend(ns_metadata(form));
    Form::List(forms, form.pos())
}

/// What sets the metadata of the namespace an `ns` form declares, as
/// Clojure's `ns` resets it: the metadata on its name, merged with its
/// docstring as `:doc` and its attribute map, the later replacing the
/// earlier. None when it has none, as Clojure's `ns` then leaves the
/// metadata as it is.
fn ns_metadata(form: &Form) -> Option<Form> {
    let Form::List(items, pos) = form else { return None };
    let name = items.get(1)?;
    let Form::Symbol(symbol) = clorus_syntax::reader::without_meta(name) else { return None };
    let mut entries: Vec<(Form, Form)> = Vec::new();
    let mut set = |key: Form, value: Form| {
        entries.retain(|(existing, _)| *existing != key);
        entries.push((key, value));
    };
    let mut named = name;
    while let Form::Meta { meta, form } = named {
        if let Form::Map(meta) = meta.as_ref() {
            for (key, value) in meta {
                set(key.clone(), value.clone());
            }
        }
        named = form;
    }
    let mut rest = items[2..].iter().peekable();
    if let Some(Form::String(doc)) = rest.peek() {
        set(Form::Keyword("doc".into()), Form::String(doc.clone()));
        rest.next();
    }
    if let Some(Form::Map(attributes)) = rest.peek() {
        for (key, value) in attributes {
            set(key.clone(), value.clone());
        }
    }
    (!entries.is_empty()).then(|| {
        let call = vec![Form::Symbol("__clorus_ns_reset_meta".into()), Form::String(symbol.clone()), Form::Map(entries)];
        Form::List(call, *pos)
    })
}

/// A failure loading source. It is located once, at the innermost form
/// it happened in, as Clojure reports it: an error in a required file names
/// that file's form, and the files requiring it leave it as it is.
#[derive(Debug)]
enum LoadError {
    /// Located: the message, with where it happened.
    At(diagnostic::Located),
    /// Not located yet: the form being loaded is where it happened.
    Here(String),
}

impl From<String> for LoadError {
    fn from(message: String) -> Self {
        LoadError::Here(message)
    }
}

impl LoadError {

    /// The error as it is shown.
    fn message(self) -> String {
        match self {
            LoadError::At(located) => located.report,
            LoadError::Here(message) => message,
        }
    }

    /// The error raised as an exception, by code compiling code as it runs.
    fn raise(self) -> *mut Value {
        match self {
            LoadError::At(located) => located.raise(),
            LoadError::Here(message) => clorus_runtime::error::raise(clorus_runtime::error::Kind::Compile, &message),
        }
    }
}


fn location(shown: &str, at: Span) -> String {
    format!("{shown}:{}:{}", at.line, at.column)
}

/// The namespace a top-level `(in-ns 'name)` (fully expanded) enters.
fn in_ns_target(form: &Form) -> Option<String> {
    let Form::List(items, ..) = form else { return None };
    match items.as_slice() {
        [Form::Symbol(head), Form::List(quoted, ..)] if matches!(head.as_str(), "in-ns" | "clojure.core/in-ns") => {
            match quoted.as_slice() {
                [Form::Symbol(quote), Form::Symbol(name)] if quote == "quote" => Some(name.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}
