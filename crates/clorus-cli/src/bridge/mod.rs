//! A project's Rust bridge: the one library holding every adapter the
//! program calls Rust through (see `clorus-interop`), built by Cargo
//! against the project's `[rust-dependencies]`.
//!
//! It is a generated crate under the target directory, `clorus-bridge`:
//! its `Cargo.toml` names the project's Rust dependencies as Cargo specs,
//! and `clorus-interop`; its `lib.rs` is the adapters. Cargo resolves,
//! fetches and compiles everything, and keeps the crate's `Cargo.lock`, so
//! the versions stay what they were resolved to until `cargo update`.
//!
//! A build is cached: its key is a hash of everything the library depends
//! on (the generated sources, the lock file, the sources of path
//! dependencies, the Rust compiler's version and the bridge ABI). When the
//! key matches the last build's, the library is used as it is and Cargo is
//! not run at all: an edit to a program that makes no new kind of Rust call
//! never waits for `rustc`.
//!
//! The JIT loads the project's crates once per process, as a Rust `dylib`
//! of their own (`clorus_deps`, built for one set of dependencies), and
//! each build's adapters as a small Rust `dylib` linking it: a crate's
//! statics and load-time registrations exist once however often the bridge
//! is rebuilt. Each build's library is kept under a name with its key, so a
//! REPL that has one loaded can load the next beside it; a library is never
//! unloaded, as values it made may still be alive. An executable links one
//! static library of the adapters and the crates (`build_static`).

pub mod interface;
mod methods;
mod returns;
mod traits;
mod values;

use crate::manifest::RustDependency;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The name of the generated crate, and of its library.
const CRATE: &str = "clorus_bridge";

/// What a bridge is built from.
#[derive(Debug, Default, Clone)]
pub struct BridgeSpec {
    /// The project's Rust dependencies, by the name code imports them by,
    /// with paths absolute.
    pub dependencies: BTreeMap<String, RustDependency>,
    /// Adapters, by their exported symbol: each one Rust item (a function
    /// with `#[no_mangle]`, and any statics it uses).
    pub adapters: BTreeMap<String, String>,
    /// Statements the library's initializer runs once the runtime's table
    /// is installed: registering methods (see `methods`).
    pub registrations: Vec<String>,
}

/// A built bridge library.
#[derive(Debug, Clone, PartialEq)]
pub struct Bridge {
    /// For the JIT to load.
    pub dynamic_lib: PathBuf,
    /// The dependency library it links (see `DEPS_CRATE`): loaded first,
    /// once per process.
    pub deps_lib: PathBuf,
    /// Whether this call ran Cargo (false: the last build was current).
    pub built: bool,
}

/// The directory the bridge crate lives in.
pub fn bridge_dir(target: &Path) -> PathBuf {
    target.join("clorus-bridge")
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
fn unsatisfied_type(message: &str) -> Option<&str> {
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
fn uninferred(ty: &str) -> bool {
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
        self.open.union(&self.copied).copied().collect()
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
    fn passing(&self, reified: &[String], data: bool) -> Passing {
        Passing {
            copied: self.copies(),
            named: named_types(&self.said),
            reified: reified.to_vec(),
            data,
            wrapped: self.wrapped.clone(),
            likes: Vec::new(),
            returns: BTreeMap::new(),
        }
    }
}

/// How a call's open arguments may be passed: those in `copied` as copies,
/// the rest as `PASSED_AS` says, as the program's reifies (`reified`, the
/// ways `traits::ways` gives), as the types `rustc` named (`named`) and as
/// closures, wrapped as `wrapped` says; with `data` (the crates use serde),
/// also as their Clorus data.
#[derive(Debug, Default, Clone)]
struct Passing {
    copied: BTreeSet<usize>,
    named: Vec<String>,
    reified: Vec<String>,
    data: bool,
    wrapped: BTreeMap<usize, &'static str>,
    /// The program's handle types, by an expression of each (see `LIKE`).
    likes: Vec<String>,
    /// For closures whose code says what they return, by argument: the
    /// ways of passing each returning that (see `returns`), tried before
    /// the others.
    returns: BTreeMap<usize, Vec<String>>,
}

impl From<String> for BuildError {
    fn from(report: String) -> Self {
        BuildError { adapters: BTreeMap::new(), report }
    }
}

/// Build `spec`'s bridge in `target` (the project's target directory), or
/// reuse the last build when nothing it depends on changed: the adapters'
/// library, linking the dependency library, which is built once for the
/// project's dependencies.
pub fn build(spec: &BridgeSpec, target: &Path, verbose: bool) -> Result<Bridge, BuildError> {
    let dir = bridge_dir(target);
    let written = write_crate(spec, &dir)?;
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let (kept, deps) = (kept_library(&dir, &key), kept_deps(&dir, &written.deps_key));
    if kept.is_file() && deps.is_file() {
        if verbose {
            eprintln!("   Rust bridge {key}: current, Cargo not run");
        }
        return Ok(Bridge { dynamic_lib: kept, deps_lib: deps, built: false });
    }

    crate::status::status("Compiling", format!("Rust bridge ({} adapters)", spec.adapters.len()));
    let output = cargo(spec, &dir, &["build", "--release", "--lib", "--features", "shared", "--message-format=json"])?;
    if !output.status.success() {
        return Err(rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &written.lib_rs, &written.lines));
    }
    let built_dir = dir.join("target/release");
    let (dynamic, built_deps) = (built_dir.join(dynamic_name(CRATE)), built_dir.join(dynamic_name(DEPS_CRATE)));
    for path in [&dynamic, &built_deps] {
        if !path.is_file() {
            return Err(format!("cargo built the Rust bridge but left no {}", path.display()).into());
        }
    }
    // The dependency library under the name it was linked as, where the
    // adapters' run path finds it; once, as a process may have it loaded.
    if !deps.is_file() {
        fs::create_dir_all(deps.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
        copy_atomically(&built_deps, &deps)?;
    }
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let kept = kept_library(&dir, &key);
    fs::create_dir_all(kept.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
    copy_atomically(&dynamic, &kept)?;
    Ok(Bridge { dynamic_lib: kept, deps_lib: deps, built: true })
}

/// Build `spec`'s bridge as a static library holding the project's crates
/// itself, for an executable to link (which has every call the program
/// makes, so no other library), or reuse the last such build.
pub fn build_static(spec: &BridgeSpec, target: &Path) -> Result<PathBuf, BuildError> {
    let dir = bridge_dir(target);
    let written = write_crate(spec, &dir)?;
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let kept = kept_static(&dir, &key);
    if kept.is_file() {
        return Ok(kept);
    }
    crate::status::status("Compiling", format!("Rust bridge for the executable ({} adapters)", spec.adapters.len()));
    let output = cargo(spec, &dir, &["rustc", "--release", "--lib", "--crate-type", "staticlib", "--message-format=json"])?;
    if !output.status.success() {
        return Err(rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &written.lib_rs, &written.lines));
    }
    let built = dir.join("target/release").join(format!("lib{CRATE}.a"));
    if !built.is_file() {
        return Err(format!("cargo built the Rust bridge but left no {}", built.display()).into());
    }
    fs::create_dir_all(kept.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
    copy_atomically(&built, &kept)?;
    Ok(kept)
}

/// What `rustc` says of `probes` (Rust items, by name), built with
/// `spec`'s dependencies and adapters: `cargo check`, once, over all of
/// them. A probe it rejected is in the result, with what it said.
/// What names a directory to keep each check's probes in, for working on
/// the bridge: the source checked and what `rustc` said of it, numbered in
/// the order they ran.
const KEEP_PROBES: &str = "CLORUS_BRIDGE_PROBES";

fn keep_probes(lib_rs: &str, said: &[u8]) {
    let Some(dir) = std::env::var_os(KEEP_PROBES).map(PathBuf::from) else { return };
    let _ = fs::create_dir_all(&dir);
    let n = fs::read_dir(&dir).map(|entries| entries.count() / 2).unwrap_or(0);
    let _ = fs::write(dir.join(format!("{n:03}.rs")), lib_rs);
    let _ = fs::write(dir.join(format!("{n:03}.json")), said);
}

pub fn check(spec: &BridgeSpec, probes: &BTreeMap<String, String>, target: &Path) -> Result<BTreeMap<String, Rejected>, String> {
    let dir = bridge_dir(target);
    fs::create_dir_all(dir.join("src")).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut adapters = spec.adapters.clone();
    adapters.extend(probes.iter().map(|(name, source)| (name.clone(), source.clone())));
    let probing = BridgeSpec { dependencies: spec.dependencies.clone(), adapters, registrations: Vec::new() };
    let Written { lib_rs, lines, .. } = write_crate(&probing, &dir)?;
    let output = cargo(spec, &dir, &["check", "--release", "--lib", "--message-format=json"])?;
    keep_probes(&lib_rs, &output.stdout);
    if output.status.success() {
        return Ok(BTreeMap::new());
    }
    let error = rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &lib_rs, &lines);
    if error.adapters.is_empty() {
        return Err(error.to_string());
    }
    Ok(error.adapters.into_iter().filter(|(name, _)| probes.contains_key(name)).collect())
}

/// The Rust types a Clorus value of each kind can be passed as, to a
/// parameter whose type is generic, in the order they are tried: the
/// first that the parameter accepts is the one passed.
const PASSED_AS: &[(&str, &str, &[&str])] = &[
    ("String", "a string", &["&str", "String"]),
    ("Long", "an integer", &["i64", "u64", "i32", "u32", "usize"]),
    ("Double", "a double", &["f64", "f32"]),
    ("Bool", "a boolean", &["bool"]),
];

/// The kind of value passed to a parameter taking a Rust type by value:
/// a handle, whose value is copied.
const COPIED: (&str, &str, &[&str]) = ("Handle", "a Rust value", &[BY_COPY]);

/// The "type" a handle is passed as to a parameter taking a value: a copy
/// of the value it holds (see `clorus_interop::cloned`).
const BY_COPY: &str = "<copy>";

/// The "type" a handle is passed as to a parameter taking a value that
/// cannot be copied (nor read from its data): the value itself, taken from
/// the handle, as a method taking `self` takes it (see
/// `clorus_interop::taken`).
const BY_TAKING: &str = "<taken>";

/// The "type" a handle is passed as to a generic parameter `rustc` named
/// a type for: a copy of the value, of that type (`<copy>:Point`).
const BY_COPY_OF: &str = "<copy>:";

/// The "type" a handle is passed as to a generic parameter for the types
/// the program's values have: a copy of the value, of the type of the
/// expression that follows (a candidate's: see `methods`), so an `Rgba`
/// is given where Rust takes `impl Into<Fill>`.
const LIKE: &str = "<like>:";

/// The argument made from a handle passed `LIKE` an expression: its arm
/// takes handles of that type alone (see `like_guard`).
fn like_argument(ty: &str, arg: &str) -> Option<String> {
    ty.strip_prefix(LIKE).map(|expr| format!("clorus_interop::cloned_like({arg}, || clorus_interop::returned_type!({expr}))?"))
}

/// Whether argument `i` is a handle of the type a `LIKE` way names.
fn like_guard(ty: &str, i: usize) -> Option<String> {
    ty.strip_prefix(LIKE).map(|expr| format!("clorus_interop::holds_like(a{i}, || clorus_interop::returned_type!({expr}))"))
}

/// The `LIKE` ways among accepted types: the expressions they name.
fn likes_among(accepted: &[Vec<String>]) -> Vec<String> {
    let mut likes: Vec<String> = Vec::new();
    for expr in accepted.iter().flatten().filter_map(|ty| ty.strip_prefix(LIKE)) {
        if !likes.iter().any(|l| l == expr) {
            likes.push(expr.to_string());
        }
    }
    likes
}

/// How an adapter makes an argument: `ARG_NEW` followed by its number.
const ARG_NEW: &str = "clorus_interop::Arg::new(a";

/// The kind of value passed to a generic parameter taking a closure (`F:
/// Fn(i64) -> i64`): a function, or what Clojure calls as one. Its "types"
/// are closures of each number of parameters, `CLOSURE` and the number;
/// `rustc` keeps the one the function's bound takes.
const CALLABLE: (&str, &str) = ("Callable", "a function");

/// The "type" a function is passed as: a closure calling it, of the
/// number of parameters that follows.
const CLOSURE: &str = "<closure>:";

/// The most parameters a closure is tried with.
const MOST_CLOSURE_PARAMETERS: usize = 3;

/// The "type" a value is passed as to a parameter taking a type that is
/// `Deserialize` (a `Person`), when the crates use serde: one read from
/// the value's Clorus data (see `clorus_interop::data::read`).
const READ: &str = "<read>";

/// The types any value is passed as, its Clorus data, to a generic
/// parameter (`T: Serialize`), when the crates use serde: tried after
/// every other way.
const AS_DATA: &[&str] = &["clorus_interop::data::Data", "&clorus_interop::data::Data"];

/// What ends a combination's types when the call's value is settled as
/// Clorus data, when the crates use serde: for a function whose caller
/// chooses the type it returns (`from_str::<T>`), the call wrapped in
/// `clorus_interop::data::settled`.
const SETTLED: &str = "<settled>";

/// Whether a combination's `types` settle the call's value as data.
fn settles<S: AsRef<str>>(open: &[usize], types: &[S]) -> bool {
    types.len() > open.len() && types.last().is_some_and(|ty| ty.as_ref() == SETTLED)
}

/// Whether accepted `types` pass a value as data: what their combinations
/// were made with.
fn uses_data(types: &[Vec<String>]) -> bool {
    types.iter().flatten().any(|ty| is_data_way(ty))
}

fn is_data_way(ty: &str) -> bool {
    ty == READ || ty == SETTLED || AS_DATA.contains(&ty)
}

/// `expr`, a call, settled as data when a combination's `types` say so.
fn settled_call<S: AsRef<str>>(open: &[usize], types: &[S], expr: String) -> String {
    if settles(open, types) {
        format!("clorus_interop::data::settled({expr})")
    } else {
        expr
    }
}

/// What follows a closure's number of parameters when it returns the
/// Clorus function's value itself: for a function whose bound leaves the
/// closure's return type open (`impl FnOnce() -> T`).
const RETURNING_VALUE: &str = ":value";

/// What follows it when the closure returns a future of the function's
/// value (`F: Fn(T) -> Fut, Fut: Future<Output = U>`): see
/// `clorus_interop::CallbackFuture`.
const RETURNING_FUTURE: &str = ":future";

/// What follows it when the closure returns that future boxed and pinned,
/// as async handler APIs take one (`Fn(T) -> Pin<Box<dyn Future<Output =
/// U> + Send>>`, futures' `BoxFuture`).
const RETURNING_PINNED: &str = ":pinned";

/// What follows it when the closure is an async one, for `AsyncFn(T) -> U`
/// (whose parameter types `rustc` gives an async closure, not one
/// returning a future), awaiting the same future.
const ASYNC: &str = ":async";

/// How a closure is wrapped for a parameter of the type `rustc` named, a
/// closure trait object in a box or behind a reference: `box` for
/// `Box<dyn Fn(i64) -> i64>`, `arc` and `rc` for `Arc` and `Rc`, `ref` and
/// `mut` for `&dyn Fn` and `&mut dyn FnMut`. None for any other type.
fn closure_wrapper(ty: &str) -> Option<&'static str> {
    const BOXES: [(&str, &str); 6] = [
        ("Box<", "box"),
        ("std::boxed::Box<", "box"),
        ("Arc<", "arc"),
        ("std::sync::Arc<", "arc"),
        ("Rc<", "rc"),
        ("std::rc::Rc<", "rc"),
    ];
    // A reference's lifetime (`&'a dyn Fn`) is no part of the trait.
    let without_lifetime = |rest: &str| -> String {
        match rest.strip_prefix('\'') {
            Some(named) => named.split_once(' ').map(|(_, r)| r.to_string()).unwrap_or_default(),
            None => rest.to_string(),
        }
    };
    let (wrapper, inner) = if let Some(rest) = ty.strip_prefix('&') {
        let rest = without_lifetime(rest);
        match rest.strip_prefix("mut ") {
            Some(rest) => ("mut", rest.to_string()),
            None => ("ref", rest),
        }
    } else {
        let (prefix, wrapper) = BOXES.iter().find(|(prefix, _)| ty.starts_with(prefix))?;
        (*wrapper, ty[prefix.len()..].strip_suffix('>')?.to_string())
    };
    let inner = inner.trim().strip_prefix("dyn ")?.trim_start();
    // A higher-ranked closure (`for<'a> Fn(&'a str)`) is one too.
    let inner = match inner.strip_prefix("for<") {
        Some(rest) => rest.split_once("> ").map(|(_, r)| r)?,
        None => inner,
    };
    ["Fn(", "FnMut(", "FnOnce("].iter().any(|t| inner.starts_with(t)).then_some(wrapper)
}

/// Whether `ty` is a plain function pointer (`fn(i64) -> i64`, `unsafe
/// extern "C" fn()`), which holds no closure.
fn is_fn_pointer(ty: &str) -> bool {
    let mut ty = ty.trim();
    if let Some(rest) = ty.strip_prefix("for<") {
        ty = rest.split_once("> ").map(|(_, r)| r).unwrap_or(rest);
    }
    ty = ty.strip_prefix("unsafe ").unwrap_or(ty);
    if let Some(rest) = ty.strip_prefix("extern ") {
        ty = rest.split_once(' ').map(|(_, r)| r).unwrap_or(rest);
    }
    ty.starts_with("fn(")
}

/// Why a call taking a function pointer cannot be made from Clorus.
fn takes_pointer(call: &clorus::RustCall, argument: usize, ty: &str) -> String {
    format!(
        "{}: argument {argument} is a Rust function pointer (`{ty}`), which cannot hold a Clorus function; \
         call it from Rust code written with rust/defn",
        call.path
    )
}

/// The closure `ty` (`CLOSURE`, an optional wrapper and its shape) names,
/// wrapped as its wrapper says (see `closure_wrapper`).
fn wrapped_closure(function: &str, ty: &str) -> String {
    let shape = &ty[CLOSURE.len()..];
    let Some((wrapper, rest)) = shape.split_once(':').filter(|(w, _)| w.parse::<usize>().is_err()) else {
        return closure(function, ty);
    };
    let inner = closure(function, &format!("{CLOSURE}{rest}"));
    match wrapper {
        "box" => format!("Box::new({inner})"),
        "arc" => format!("std::sync::Arc::new({inner})"),
        "rc" => format!("std::rc::Rc::new({inner})"),
        "mut" => format!("&mut {inner}"),
        _ => format!("&{inner}"),
    }
}

/// The wrappers of the closures in `accepted` types, by argument: what
/// `Passing::wrapped` was when they were accepted.
fn wrapped_among(open: &[usize], accepted: &[Vec<String>]) -> BTreeMap<usize, &'static str> {
    let mut wrapped = BTreeMap::new();
    for types in accepted {
        for (at, ty) in types.iter().enumerate().take(open.len()) {
            let Some(shape) = ty.strip_prefix(CLOSURE) else { continue };
            let Some((wrapper, _)) = shape.split_once(':') else { continue };
            if let Some(known) = ["box", "arc", "rc", "ref", "mut"].iter().find(|w| **w == wrapper) {
                wrapped.insert(open[at], *known);
            }
        }
    }
    wrapped
}

/// A closure calling the Clorus function `function` (an expression giving
/// a `clorus_interop::Function`), as `ty` (`CLOSURE` and the rest) says:
/// its number of parameters, whose types are what the function it is
/// passed to says, and its return type, that function's too, unless it
/// returns the Clorus value.
fn closure(function: &str, ty: &str) -> String {
    let shape = &ty[CLOSURE.len()..];
    if let Some((n, expr)) = shape.split_once(returns::RETURNING_LIKE) {
        return returns::closure(function, n.parse().unwrap_or(0), expr);
    }
    let future = shape.strip_suffix(RETURNING_FUTURE).map(|n| (n, "move |", "", false));
    let pinned = shape.strip_suffix(RETURNING_PINNED).map(|n| (n, "move |", "", true));
    let awaited = shape.strip_suffix(ASYNC).map(|n| (n, "async move |", ".await", false));
    if let Some((n, opening, awaits, pin)) = future.or(pinned).or(awaited) {
        let params: Vec<String> = (1..=n.parse().unwrap_or(0)).map(|i| format!("x{i}")).collect();
        let passed: Vec<String> =
            params.iter().map(|p| format!("clorus_interop::callback_arg(clorus_interop::arg_of!({p}))")).collect();
        let future = format!("clorus_interop::callback_future(function.clone(), vec![{}]){awaits}", passed.join(", "));
        let future = if pin { format!("Box::pin({future})") } else { future };
        return format!("{{ let function: clorus_interop::Function = {function}; {opening}{}| {future} }}", params.join(", "));
    }
    let (n, returns) = match shape.strip_suffix(RETURNING_VALUE) {
        Some(n) => (n, " -> clorus_interop::Owned"),
        None => (shape, ""),
    };
    let params: Vec<String> = (1..=n.parse().unwrap_or(0)).map(|i| format!("x{i}")).collect();
    let passed: String = params.iter().map(|p| format!(", {p}")).collect();
    format!(
        "{{ let function: clorus_interop::Function = {function}; move |{}|{returns} {{ clorus_interop::called!(function{passed}) }} }}",
        params.join(", ")
    )
}

/// The kind a value has when it is passed as a type `rustc` named (see
/// `named_types`): any kind, its conversion saying whether it fits.
const ANY_KIND: &str = "_";

/// The most types `rustc` names that a generic argument is tried as.
const MOST_NAMED: usize = 4;

/// The types `rustc` names as expected in what it `said` of a call (the
/// `(f64, f64)` of a `From<(f64, f64)>` it found implemented), which a
/// generic argument may be passed as beside `PASSED_AS`'s: so a value
/// converts to whatever type the function's implementations take.
fn named_types(said: &str) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for (at, _) in said.match_indices("expected `") {
        let rest = &said[at + "expected `".len()..];
        let Some(end) = rest.find('`') else { continue };
        let ty = &rest[..end];
        let passed_as = PASSED_AS.iter().any(|(_, _, candidates)| candidates.contains(&ty));
        if !uninferred(ty) && !passed_as && !ty.contains('&') && !named.iter().any(|n| n == ty) {
            named.push(ty.to_string());
        }
    }
    named.truncate(MOST_NAMED);
    named
}

/// The types among `accepted` that are not `PASSED_AS`'s or copies: those
/// `rustc` named.
fn named_among(accepted: &[Vec<String>]) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for ty in accepted.iter().flatten() {
        let ty = ty.strip_prefix(BY_COPY_OF).unwrap_or(ty);
        let known = ty == BY_COPY
            || ty == BY_TAKING
            || is_data_way(ty)
            || ty.starts_with(CLOSURE)
            || ty.starts_with(LIKE)
            || traits::is_way(ty)
            || PASSED_AS.iter().any(|(_, _, candidates)| candidates.contains(&ty));
        if !known && !named.iter().any(|n| n == ty) {
            named.push(ty.to_string());
        }
    }
    named
}

/// Each combination of types the `open` arguments of a call can be passed
/// as, those in `copied` as copies and the rest as `PASSED_AS` says, then
/// as the program's reifies (`reified`, the ways `traits::ways` gives),
/// the types `named` and closures: the kinds of value, and the types they
/// are passed as. With `data` (the crates use serde), a value is also
/// passed as its data, and each combination is tried again with the
/// call's value settled as data (see `SETTLED`).
fn combinations(open: &[usize], passing: &Passing) -> Vec<(Vec<&'static str>, Vec<String>)> {
    let Passing { copied, named, reified, data, wrapped, likes, returns } = passing;
    let data = *data;
    // Each combination: the kinds, and the types the open arguments get.
    let mut combinations: Vec<(Vec<&str>, Vec<String>)> = vec![(Vec::new(), Vec::new())];
    for i in open {
        let mut ways: Vec<(&'static str, String)> = Vec::new();
        if copied.contains(i) {
            ways.push((COPIED.0, BY_COPY.to_string()));
            if data {
                ways.push((ANY_KIND, READ.to_string()));
            }
            // A value neither copied nor read, taken: tried last, as it
            // uses the handle up.
            ways.push((COPIED.0, BY_TAKING.to_string()));
        } else {
            for (kind, _, candidates) in PASSED_AS {
                ways.extend(candidates.iter().map(|ty| (*kind, ty.to_string())));
            }
            // A reify of a Rust trait, as the struct implementing it: tried
            // before the ways that take any kind of value, as its arm
            // takes only its reify's values.
            ways.extend(reified.iter().map(|ty| (traits::REIFIED.0, ty.clone())));
            // A type `rustc` named takes a value converting to it, or a
            // copy of a handle's value of it.
            ways.extend(named.iter().map(|ty| (ANY_KIND, ty.clone())));
            ways.extend(named.iter().map(|ty| (COPIED.0, format!("{BY_COPY_OF}{ty}"))));
            // A handle, as a copy of its value of its own type: each type
            // the program's values have.
            ways.extend(likes.iter().map(|expr| (COPIED.0, format!("{LIKE}{expr}"))));
            // A function whose code says what it returns, as a closure
            // returning that.
            ways.extend(returns.get(i).into_iter().flatten().map(|ty| (CALLABLE.0, ty.clone())));
            // A function, as a closure: of each number of parameters; in its
            // box, or behind its reference, for a parameter taking one so.
            match wrapped.get(i) {
                Some(wrapper) => {
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}{RETURNING_VALUE}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}{RETURNING_PINNED}"))));
                }
                None => {
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_VALUE}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_FUTURE}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_PINNED}"))));
                    ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{ASYNC}"))));
                }
            }
            if data {
                ways.extend(AS_DATA.iter().map(|ty| (ANY_KIND, ty.to_string())));
            }
        }
        let mut next = Vec::new();
        for (kinds, types) in &combinations {
            for (kind, ty) in &ways {
                let (mut k, mut t) = (kinds.clone(), types.clone());
                k.push(*kind);
                t.push(ty.clone());
                next.push((k, t));
            }
        }
        combinations = next;
    }
    if data {
        let settled: Vec<_> = combinations
            .iter()
            .map(|(kinds, types)| (kinds.clone(), types.iter().cloned().chain([SETTLED.to_string()]).collect()))
            .collect();
        combinations.extend(settled);
    }
    combinations
}

/// The probes of an adapter calling `call` whose `open` arguments' types
/// are generic: each the call with those arguments as one combination of
/// `PASSED_AS` types, by name.
fn probes_for(call: &clorus::RustCall, open: &[usize], passing: &Passing) -> Vec<(String, Vec<&'static str>, Vec<String>)> {
    combinations(open, passing)
        .into_iter()
        .enumerate()
        .map(|(i, (kinds, types))| (format!("{}_probe_{i}", call.symbol), kinds, types))
        .collect()
}

/// An adapter's arguments, from its parameters `a1`..: each converted for
/// the parameter it is passed to, those in `open` as `types` say. `callee`
/// is what a conversion's error names.
fn arguments<S: AsRef<str>>(callee: &str, arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    (1..=arity)
        .map(|i| {
            let arg = format!("&{ARG_NEW}{i}, {i}, {callee:?})");
            match open.iter().position(|o| *o == i).map(|at| types[at].as_ref()) {
                Some(BY_COPY) => format!("clorus_interop::cloned({arg})?"),
                Some(BY_TAKING) => format!("clorus_interop::taken({arg})?"),
                Some(READ) => format!("clorus_interop::data::read({arg})?"),
                Some(ty) if ty.starts_with(BY_COPY_OF) => format!("clorus_interop::cloned::<{}>({arg})?", &ty[BY_COPY_OF.len()..]),
                Some(ty) if ty.starts_with(LIKE) => like_argument(ty, &arg).expect("a like way"),
                Some(ty) if ty.starts_with(CLOSURE) => wrapped_closure(&format!("clorus_interop::arg_at({arg})?"), ty),
                Some(ty) if traits::is_way(ty) => traits::argument(ty, &arg).expect("a reify's way"),
                Some(ty) => format!("clorus_interop::arg_at::<{ty}>({arg})?"),
                None => format!("clorus_interop::arg_at({arg})?"),
            }
        })
        .collect()
}

/// The same arguments for code that is type-checked and never run, which
/// names the type a call returns (see `methods`).
fn typed_arguments<S: AsRef<str>>(arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    (1..=arity)
        .map(|i| match open.iter().position(|o| *o == i).map(|at| types[at].as_ref()) {
            Some(ty) if ty.starts_with(BY_COPY_OF) => format!("clorus_interop::never::<{}>()", &ty[BY_COPY_OF.len()..]),
            Some(ty) if ty.starts_with(LIKE) => format!("clorus_interop::never_like(|| clorus_interop::returned_type!({}))", &ty[LIKE.len()..]),
            Some(ty) if ty.starts_with(CLOSURE) => wrapped_closure("clorus_interop::never()", ty),
            Some(ty) if traits::is_way(ty) => traits::never(ty).expect("a reify's way"),
            Some(ty) if ty != BY_COPY && ty != BY_TAKING && ty != READ => format!("clorus_interop::never::<{ty}>()"),
            _ => "clorus_interop::never()".to_string(),
        })
        .collect()
}

/// Expressions, type-checked and never run, of the types the closures
/// among a call's arguments are lent (`&mut Counter` gives `Counter`): the
/// call, each such closure replaced by one recording its parameter's type
/// (see `clorus_interop::lend_type`). A parameter that is no reference
/// gives an expression `rustc` rejects, which names no type.
fn lent_exprs<S: AsRef<str>>(target: &str, arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    let mut exprs = Vec::new();
    for (at, ty) in types.iter().enumerate().take(open.len()) {
        let ty = ty.as_ref();
        let Some(shape) = ty.strip_prefix(CLOSURE) else { continue };
        // Its wrapper, if any, and its number of parameters, of a closure
        // returning what it is given (one returning a future does later).
        let (wrapper, rest) = match shape.split_once(':') {
            Some((w, rest)) if w.parse::<usize>().is_err() => (Some(w), rest),
            _ => (None, shape),
        };
        let rest = rest.split(returns::RETURNING_LIKE).next().unwrap_or(rest);
        let Ok(n) = rest.strip_suffix(RETURNING_VALUE).unwrap_or(rest).parse::<usize>() else { continue };
        for j in 1..=n {
            let params: Vec<String> = (1..=n).map(|i| format!("x{i}")).collect();
            let recording = format!(
                "move |{}| {{ clorus_interop::lend_type(lent, x{j}); clorus_interop::never() }}",
                params.join(", ")
            );
            let recording = match wrapper {
                Some("box") => format!("Box::new({recording})"),
                Some("arc") => format!("std::sync::Arc::new({recording})"),
                Some("rc") => format!("std::rc::Rc::new({recording})"),
                Some("mut") => format!("&mut {recording}"),
                Some(_) => format!("&{recording}"),
                None => recording,
            };
            let mut args = typed_arguments(arity, open, types);
            args[open[at] - 1] = recording;
            exprs.push(format!(
                "{{ let lent = clorus_interop::lent_slot(); let _ = || {target}({}); clorus_interop::lent_type(lent) }}",
                args.join(", ")
            ));
        }
    }
    exprs
}

/// The call expression an adapter makes, arguments in `open` given `types`.
fn call_expression<S: AsRef<str>>(call: &clorus::RustCall, open: &[usize], types: &[S]) -> String {
    let args = arguments(&call.path, call.arity, open, types);
    format!("clorus_interop::returned!({})", settled_call(open, types, format!("{}({})", call.target(), args.join(", "))))
}

fn parameters(call: &clorus::RustCall) -> String {
    (1..=call.arity).map(|i| format!("a{i}: clorus_interop::RawValue")).collect::<Vec<_>>().join(", ")
}

/// An adapter's first statement: its call forwarded to the newest bridge
/// library's adapter of the same name, when one was loaded after this one
/// (see `clorus_interop::newer`).
fn forwarding(call: &clorus::RustCall) -> String {
    let args: String = (1..=call.arity).map(|i| format!(", a{i}")).collect();
    format!("clorus_interop::forward!(\"{}\"{args});\n    ", call.symbol)
}

/// The adapter for `call` whose `open` arguments are generic, from the
/// probes `accepted` kept: it passes each such argument as the first type
/// its kind of value can be that the function accepts, and refuses any
/// other kind of value. None when no kind of value is accepted.
fn dispatching_adapter(
    call: &clorus::RustCall,
    open: &[usize],
    passing: &Passing,
    accepted: &BTreeSet<String>,
) -> Option<(String, Vec<Vec<String>>)> {
    let mut arms: Vec<Arm> = Vec::new();
    let mut accepted_types = Vec::new();
    for (name, kinds, types) in probes_for(call, open, passing) {
        // One arm for each kind of value, but one for each reify (its
        // guard tells it).
        let same = |arm: &Arm| arm.kinds == kinds && (!kinds.contains(&traits::REIFIED.0) || reifies_of(&arm.types) == reifies_of(&types));
        if accepted.contains(&name) && !arms.iter().any(same) {
            arms.push(Arm { kinds, expression: call_expression(call, open, &types), types: types.clone() });
            accepted_types.push(types);
        }
    }
    if arms.is_empty() {
        return None;
    }
    let body = dispatching_body(&call.path, open, &arms);
    Some((
        format!(
            "/// `{path}`, called with {arity} argument{s}, generic in argument{os} {opens}.\n\
             #[no_mangle]\n\
             pub unsafe extern \"C\" fn {symbol}({params}) -> clorus_interop::RawValue {{\n    \
             {forward}clorus_interop::call(|| {body})\n}}\n",
            forward = forwarding(call),
            path = call.path,
            arity = call.arity,
            s = if call.arity == 1 { "" } else { "s" },
            os = if open.len() == 1 { "" } else { "s" },
            opens = open.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "),
            symbol = call.symbol,
            params = parameters(call),
        ),
        accepted_types,
    ))
}

/// An arm of a dispatching adapter: the kinds of value its open arguments
/// are, the types they are passed as, and the call passing them.
struct Arm<'k> {
    kinds: Vec<&'k str>,
    types: Vec<String>,
    expression: String,
}

/// The reifies among a combination's types.
fn reifies_of(types: &[String]) -> Vec<&String> {
    types.iter().filter(|ty| traits::is_way(ty)).collect()
}

/// A call's body that passes each `open` argument as the first type its
/// kind of value can be that the callee accepts (`arms`), and refuses any
/// other kind of value, naming `callee`.
fn dispatching_body(callee: &str, open: &[usize], arms: &[Arm]) -> String {
    // No argument to tell apart: the one way the call is made.
    if open.is_empty() {
        return arms.first().map(|arm| arm.expression.clone()).unwrap_or_default();
    }
    let scrutinee: Vec<String> =
        open.iter().map(|i| format!("clorus_interop::Value::from_raw(a{i}).kind()")).collect();
    let mut body = String::new();
    for arm in arms {
        let pattern: Vec<String> = arm
            .kinds
            .iter()
            .map(|k| if [ANY_KIND, CALLABLE.0, traits::REIFIED.0].contains(k) { "_".to_string() } else { format!("clorus_interop::Kind::{k}") })
            .collect();
        // A reify's arm takes its reify's values alone.
        let guards: Vec<String> = arm.types.iter().zip(open).filter_map(|(ty, i)| traits::guard(ty, *i).or_else(|| like_guard(ty, *i))).collect();
        let guard = if guards.is_empty() { String::new() } else { format!(" if {}", guards.join(" && ")) };
        body.push_str(&format!("            ({},){guard} => {},\n", pattern.join(", "), arm.expression));
    }
    // What each open argument may be, for the error a value of another
    // kind gets.
    let wanted: Vec<String> = open
        .iter()
        .enumerate()
        .map(|(at, i)| {
            let mut names: Vec<String> = Vec::new();
            for arm in arms {
                let kind = arm.kinds[at];
                let described = PASSED_AS.iter().chain([&COPIED]).find(|(k, _, _)| *k == kind).map(|(_, d, _)| d.to_string());
                let described = described
                    .or((kind == CALLABLE.0).then(|| CALLABLE.1.to_string()))
                    .or_else(|| traits::described(&arm.types[at]));
                let Some(described) = described else { continue };
                if !names.contains(&described) {
                    names.push(described);
                }
            }
            format!("argument {i} must be {}", names.join(" or "))
        })
        .collect();
    body.push_str(&format!(
        "            _ => Err(clorus_interop::Error::new(clorus_interop::ErrorKind::Cast, {:?})),\n",
        format!("{callee}: {}", wanted.join("; "))
    ));
    format!("{{\n        match ({},) {{\n{body}        }}\n    }}", scrutinee.join(", "))
}

/// `Cargo.toml` of the bridge crate.
/// The bridge crate as written: the text its build depends on (both
/// manifests), its `src/lib.rs` and the lines each adapter takes, and the
/// key of the dependency library it links.
struct Written {
    cargo_toml: String,
    lib_rs: String,
    lines: Vec<(usize, usize, String)>,
    deps_key: String,
}

/// Write the bridge crate for `spec` to `dir`: its manifest, build script
/// and `src/lib.rs`, and the dependency library's (`deps/`). What the
/// project's crates use (tokio, whose futures need its runtime; `Stream`;
/// serde) is what a resolution of them alone says (see `resolve_uses`).
fn write_crate(spec: &BridgeSpec, dir: &Path) -> Result<Written, String> {
    for src in [dir.join("src"), dir.join("deps/src")] {
        fs::create_dir_all(&src).map_err(|e| format!("cannot create {}: {e}", src.display()))?;
    }
    let uses = resolve_uses(spec, dir)?;
    let deps_toml = deps_cargo_toml(spec, uses)?;
    write_if_changed(&dir.join("deps/Cargo.toml"), &deps_toml)?;
    write_if_changed(&dir.join("deps/src/lib.rs"), &deps_lib_rs(spec))?;
    let deps_key = dependencies_key(spec, dir, &deps_toml)?;
    let libstd = toolchain_libraries(dir)?;
    let deps_name = dynamic_name(&deps_stem(&deps_key));
    let deps_linking = Linking { when: None, run_paths: std::slice::from_ref(&libstd), install_name: Some(&deps_name), lenient: true };
    write_if_changed(&dir.join("deps/build.rs"), &build_rs(&deps_linking))?;
    let cargo_toml = cargo_toml(spec, uses)?;
    let (lib_rs, lines) = lib_rs(spec, uses);
    write_if_changed(&dir.join("Cargo.toml"), &cargo_toml)?;
    let run_paths = [libstd, kept_deps_dir(dir, &deps_key)];
    let adapters_linking = Linking { when: Some("shared"), run_paths: &run_paths, install_name: None, lenient: false };
    write_if_changed(&dir.join("build.rs"), &build_rs(&adapters_linking))?;
    write_if_changed(&dir.join("src/lib.rs"), &lib_rs)?;
    Ok(Written { cargo_toml: format!("{cargo_toml}\n{deps_toml}"), lib_rs, lines, deps_key })
}

/// What the project's crates use, from `Cargo.lock` as resolving them
/// alone writes it: before the bridge turns on what it adds for them
/// (tokio's runtime), which would otherwise keep itself on. Resolved again
/// when the dependencies change, else as kept.
fn resolve_uses(spec: &BridgeSpec, dir: &Path) -> Result<Uses, String> {
    let plain = (cargo_toml(spec, Uses::default())?, deps_cargo_toml(spec, Uses::default())?);
    let stamp = blake3::hash(format!("{}\n{}", plain.0, plain.1).as_bytes()).to_hex()[..16].to_string();
    let kept = dir.join(USES_FILE);
    if dir.join("Cargo.lock").is_file() {
        if let Some((_, uses)) = read_json::<(String, Uses)>(&kept).filter(|(at, _)| *at == stamp) {
            return Ok(uses);
        }
    }
    write_if_changed(&dir.join("Cargo.toml"), &plain.0)?;
    write_if_changed(&dir.join("deps/Cargo.toml"), &plain.1)?;
    write_if_changed(&dir.join("deps/src/lib.rs"), &deps_lib_rs(spec))?;
    if !dir.join("src/lib.rs").is_file() {
        write_if_changed(&dir.join("src/lib.rs"), &lib_rs(spec, Uses::default()).0)?;
    }
    // Resolves what the manifests say, keeping what the lock had of the rest.
    let output = cargo(spec, dir, &["metadata", "--format-version", "1"])?;
    if !output.status.success() {
        return Err(format!("cannot resolve the Rust dependencies: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let lock = fs::read_to_string(dir.join("Cargo.lock")).map_err(|e| format!("cannot read the bridge's Cargo.lock: {e}"))?;
    let uses = Uses::of(&lock);
    write_json(&kept, &(stamp, uses));
    Ok(uses)
}

/// What the project's crates use, as `resolve_uses` last found it.
const USES_FILE: &str = "uses.json";

/// Run Cargo in the bridge crate at `dir`, its output under its own
/// directory (wherever the environment would put Cargo's: a
/// `CARGO_TARGET_DIR` of the user's, or of a build running Clorus). When
/// every dependency is a local crate, offline first, so a run whose crates
/// are all at hand never touches the network; again online when Cargo says
/// it needs to fetch one (a local crate's own dependencies).
fn cargo(spec: &BridgeSpec, dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let run = |offline: bool| {
        let mut cargo = Command::new("cargo");
        cargo.args(args).current_dir(dir);
        cargo.env("CARGO_TARGET_DIR", dir.join("target")).env_remove("CARGO_BUILD_TARGET_DIR");
        if offline {
            cargo.arg("--offline");
        }
        cargo.output().map_err(|e| cannot_run("cargo", &e))
    };
    if spec.dependencies.values().all(|d| d.get_path().is_some()) {
        let output = run(true)?;
        if output.status.success() || !needs_network(&String::from_utf8_lossy(&output.stderr)) {
            return Ok(output);
        }
    }
    run(false)
}

/// Whether Cargo, run `--offline`, failed for want of what it would fetch.
fn needs_network(stderr: &str) -> bool {
    stderr.contains("--offline") || stderr.contains("offline mode")
}

/// What the crates a program uses use, as their `Cargo.lock` says, which
/// the bridge supports when they do: tokio's runtime, which tokio's futures
/// need to run on; `futures-core`'s `Stream`, which the bridge returns as a
/// value Clorus walks as a seq (see `clorus_interop::streams`); serde,
/// whose data Clorus data passes as (see `clorus_interop::data`).
#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Uses {
    tokio: bool,
    streams: bool,
    serde: bool,
}

impl Uses {
    fn of(lock: &str) -> Uses {
        Uses { tokio: depends_on(lock, "tokio"), streams: depends_on(lock, "futures-core"), serde: depends_on(lock, "serde") }
    }

    /// What the crates of the bridge built in `target` use, as resolving
    /// them found (see `resolve_uses`): nothing before its first build.
    fn in_target(target: &Path) -> Uses {
        read_json::<(String, Uses)>(&bridge_dir(target).join(USES_FILE)).map(|(_, uses)| uses).unwrap_or_default()
    }
}

/// Whether a package depends on the crate `name`, as a `Cargo.lock` says:
/// the bridge's own (whose dependencies are the project's), or any of its
/// crates; not the interop crate, whose dependencies are the bridge's,
/// turned on for what the project's crates use.
fn depends_on(lock: &str, name: &str) -> bool {
    let Ok(lock) = lock.parse::<toml::Table>() else { return false };
    let Some(packages) = lock.get("package").and_then(|p| p.as_array()) else { return false };
    let versioned = format!("{name} ");
    packages.iter().filter(|p| p.get("name").and_then(|n| n.as_str()) != Some("clorus-interop")).any(|p| {
        p.get("dependencies")
            .and_then(|d| d.as_array())
            .is_some_and(|ds| ds.iter().filter_map(|d| d.as_str()).any(|d| d == name || d.starts_with(&versioned)))
    })
}

/// The crate of the project's Rust dependencies: a Rust `dylib` the JIT
/// loads once per process, which each bridge library it loads links, so
/// each crate is there once, its statics and its load-time registrations
/// (a GUI toolkit's Objective-C classes) included, however many times the
/// bridge is rebuilt as the program grows.
const DEPS_CRATE: &str = "clorus_deps";

/// The bridge's dependencies, as both its crates depend on them alike (so
/// Cargo builds each once, and `rustc` links the adapters to the
/// dependency library's copy): the project's, and the interop crate with
/// what the project's crates use turned on (tokio's runtime, `Stream`,
/// serde).
fn dependencies_table(spec: &BridgeSpec, uses: Uses) -> Result<toml::Table, String> {
    let interop = clorus::toolchain::interop_crate_dir()?;
    let mut dependencies = toml::Table::new();
    for (name, dependency) in &spec.dependencies {
        dependencies.insert(name.clone(), dependency.cargo_spec());
    }
    let mut interop_spec = toml::Table::new();
    interop_spec.insert("path".into(), toml::Value::String(interop.to_string_lossy().into_owned()));
    let features: Vec<toml::Value> = [(uses.streams, "streams"), (uses.serde, "serde"), (uses.tokio, "tokio")]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, f)| toml::Value::String(f.to_string()))
        .collect();
    if !features.is_empty() {
        interop_spec.insert("features".into(), toml::Value::Array(features));
    }
    dependencies.insert("clorus-interop".into(), toml::Value::Table(interop_spec));
    Ok(dependencies)
}

/// `[dependencies]` as a table of its own, so each dependency's keys stay
/// under it (`[dependencies.uuid]`), however Cargo spells the spec.
fn dependencies_section(dependencies: toml::Table) -> Result<String, String> {
    let mut manifest = toml::Table::new();
    manifest.insert("dependencies".into(), toml::Value::Table(dependencies));
    toml::to_string(&manifest).map_err(|e| format!("cannot write the bridge's dependencies: {e}"))
}

/// The bridge's `Cargo.toml`: a Rust `dylib` of the adapters, which, with
/// `shared` (as the JIT builds it), links the dependency library
/// (`DEPS_CRATE`, a member of its workspace); without, an executable's
/// static library holding the crates itself (see `build_static`).
fn cargo_toml(spec: &BridgeSpec, uses: Uses) -> Result<String, String> {
    let mut dependencies = dependencies_table(spec, uses)?;
    let mut deps_spec = toml::Table::new();
    deps_spec.insert("path".into(), toml::Value::String("deps".into()));
    deps_spec.insert("optional".into(), toml::Value::Boolean(true));
    dependencies.insert(DEPS_CRATE.into(), toml::Value::Table(deps_spec));
    let dependencies = dependencies_section(dependencies)?;
    Ok(format!(
        "# Generated by clorus from Clorus.toml: edit that instead.\n\
         [package]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n\
         # Not part of any Cargo workspace the project sits in; the dependency\n\
         # library (`deps`) is a member of its own.\n[workspace]\n\n\
         [lib]\ncrate-type = [\"dylib\"]\n\n\
         [features]\n# Linking the dependency library, as the JIT loads the bridge.\nshared = [\"dep:{DEPS_CRATE}\"]\n\n\
         [profile.release]\n# A panic is an exception Clorus catches, never an abort.\npanic = \"unwind\"\n\n\
         {dependencies}"
    ))
}

/// The dependency library's `Cargo.toml`.
fn deps_cargo_toml(spec: &BridgeSpec, uses: Uses) -> Result<String, String> {
    let dependencies = dependencies_section(dependencies_table(spec, uses)?)?;
    Ok(format!(
        "# Generated by clorus from Clorus.toml: edit that instead.\n\
         [package]\nname = \"{DEPS_CRATE}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n\
         [lib]\ncrate-type = [\"dylib\"]\n\n\
         {dependencies}"
    ))
}

/// The dependency library's `src/lib.rs`: each crate, so the library holds
/// it whole for the adapters to link.
fn deps_lib_rs(spec: &BridgeSpec) -> String {
    let mut out = String::from("// Generated by clorus: the project's Rust crates, one copy per process.\n");
    for name in spec.dependencies.keys().map(|n| n.replace('-', "_")).chain(["clorus_interop".to_string()]) {
        out.push_str(&format!("pub extern crate {name};\n"));
    }
    out
}

/// How a crate's library is linked (see `build_rs`).
struct Linking<'a> {
    /// The Cargo feature it applies under (`shared`, for the adapters as
    /// the JIT loads them), or always.
    when: Option<&'a str>,
    /// Where the libraries it links are found when it is loaded: the
    /// toolchain's `libstd`, which a Rust dylib links, and the dependency
    /// library's directory.
    run_paths: &'a [PathBuf],
    /// The name the library is looked up by, for a library others link.
    install_name: Option<&'a str>,
    /// Whether a symbol its code names may be left to be found when it is
    /// loaded. A Rust `dylib` keeps all of every crate's code, used or not,
    /// and a crate may name a system library's functions in code its user
    /// never calls, relying on what links it to link that library (as gpui
    /// does for `io-surface`): the dependency library leaves those to the
    /// libraries loaded with it, as a Linux shared library does by default.
    lenient: bool,
}

/// A crate's `build.rs`, passing the link arguments `linking` says.
fn build_rs(linking: &Linking) -> String {
    let Linking { when, run_paths: dirs, install_name, lenient } = *linking;
    let mut args = Vec::new();
    if cfg!(target_os = "macos") && lenient {
        args.push("-Wl,-undefined,dynamic_lookup".to_string());
    }
    if cfg!(unix) {
        // Its calls are to its own code, never to another bridge library's
        // of the same name loaded before (ELF; Mach-O binds so already).
        if !cfg!(target_os = "macos") {
            args.push("-Wl,-Bsymbolic".to_string());
        }
        for dir in dirs {
            args.push(format!("-Wl,-rpath,{}", dir.display()));
        }
        match install_name {
            Some(name) if cfg!(target_os = "macos") => args.push(format!("-Wl,-install_name,@rpath/{name}")),
            Some(name) => args.push(format!("-Wl,-soname,{name}")),
            None => {}
        }
    }
    let lines: String = args.iter().map(|arg| format!("        println!(\"cargo:rustc-link-arg={}\");\n", arg.escape_default())).collect();
    let condition = match when {
        Some(feature) => format!("std::env::var_os(\"CARGO_FEATURE_{}\").is_some()", feature.to_uppercase()),
        None => "true".to_string(),
    };
    format!("// Generated by clorus.\nfn main() {{\n    if {condition} {{\n{lines}    }}\n}}\n")
}

/// Where the toolchain keeps its `libstd` for the host, which a Rust
/// `dylib` links.
fn toolchain_libraries(dir: &Path) -> Result<PathBuf, String> {
    let output = Command::new("rustc").args(["--print", "target-libdir"]).current_dir(dir).output().map_err(|e| cannot_run("rustc", &e))?;
    if !output.status.success() {
        return Err(format!("rustc --print target-libdir failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
}

/// `src/lib.rs` of the bridge crate: its initializer and the adapters, in
/// symbol order so the same adapters always make the same source; and the
/// lines each adapter takes (from 1), to tell which one `rustc` rejects.
fn lib_rs(spec: &BridgeSpec, uses: Uses) -> (String, Vec<(usize, usize, String)>) {
    let tokio = uses.tokio;
    let mut out = String::from(
        "// Generated by clorus: the adapters this program calls Rust through.\n\
         #![allow(unused, non_snake_case, clippy::all)]\n\n\
         // Clojure's functions on Rust values, as methods (`clorus_add`).\n\
         use clorus_interop::clojure::*;\n\n\
         // Loaded by the JIT, the project's crates are the library holding\n\
         // them, one per process, which every bridge library links.\n\
         #[cfg(feature = \"shared\")]\n\
         extern crate clorus_deps;\n\n\
         /// The generation this library is of (see `clorus_interop::forward!`).\n\
         static CLORUS_LOADED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n\n\
         /// Called by the runtime when it loads this library, with the table\n\
         /// every adapter converts values through; false refuses a runtime of\n\
         /// another bridge ABI.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn clorus_bridge_init(api: *const clorus_interop::Api) -> bool {\n    \
         if !clorus_interop::install(api) {\n        return false;\n    }\n    \
         CLORUS_LOADED_AT.store(clorus_interop::next_generation(), std::sync::atomic::Ordering::Release);\n",
    );
    if tokio {
        // Async calls on one tokio runtime, started when the first is made.
        out.push_str("    clorus_interop::run_on_tokio();\n");
    }
    for registration in &spec.registrations {
        out.push_str(&format!("    {registration}\n"));
    }
    out.push_str("    true\n}\n");
    let mut lines = Vec::new();
    for (symbol, adapter) in &spec.adapters {
        out.push('\n');
        let first = out.lines().count() + 1;
        out.push_str(adapter.trim_end());
        out.push('\n');
        lines.push((first, out.lines().count(), symbol.clone()));
    }
    (out, lines)
}

/// What Cargo's JSON messages say was wrong: each rejected adapter's errors,
/// by symbol, as `rustc` worded them (without the generated code, which is
/// not the user's).
fn rejected(json: &str, stderr: &str, lib_rs: &str, lines: &[(usize, usize, String)]) -> BuildError {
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
        // "expected `()`, found `Handle<Point>`": what a witness says.
        let found = primary.and_then(|span| span["label"].as_str()).and_then(|label| {
            let (_, found) = label.split_once("found `")?;
            Some(found.strip_suffix('`').unwrap_or(found).to_string())
        });
        // The argument the error is about, when it points at one: its
        // `arg_at(&Arg::new(aN, ...))`. (The span may cover the call, or
        // only its path.)
        let argument = primary.and_then(|span| {
            let start = span["byte_start"].as_u64()? as usize;
            let text = lib_rs.get(start..)?;
            let rest = text.strip_prefix("clorus_interop::arg_at")?;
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
                match (argument, unconvertible) {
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

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The cache key of a build: what its library depends on.
fn cache_key(spec: &BridgeSpec, dir: &Path, cargo_toml: &str, lib_rs: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(dependencies_key(spec, dir, cargo_toml)?.as_bytes());
    hasher.update(lib_rs.as_bytes());
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

/// What a build depends on besides its adapters: the dependencies (their
/// specs, the lock file, path dependencies' sources), the boundary crate,
/// the Rust compiler and the bridge ABI. What `rustc` settled holds while
/// this does.
fn dependencies_key(spec: &BridgeSpec, dir: &Path, cargo_toml: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("bridge-abi {}\n", clorus_interop::ABI_VERSION).as_bytes());
    hasher.update(rust_compiler_version(dir)?.as_bytes());
    hasher.update(cargo_toml.as_bytes());
    if let Ok(lock) = fs::read(dir.join("Cargo.lock")) {
        hasher.update(&lock);
    }
    for (name, dependency) in &spec.dependencies {
        if let Some(path) = dependency.get_path() {
            hasher.update(name.as_bytes());
            source_fingerprint(Path::new(path), &mut hasher);
        }
    }
    // The boundary crate is a path dependency too: a Clorus whose
    // boundary changed rebuilds the bridge.
    hasher.update(b"clorus-interop");
    source_fingerprint(&clorus::toolchain::interop_crate_dir()?, &mut hasher);
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

/// Why `tool` (`cargo`, `rustc`) did not run: when it is not installed,
/// what to install. Rust interop needs the Rust toolchain; nothing else in
/// Clorus does.
pub fn cannot_run(tool: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!(
            "calling Rust needs Cargo and rustc, and `{tool}` is not installed (or not on PATH): \
             install them with rustup, from https://rustup.rs"
        )
    } else {
        format!("cannot run {tool}: {error}")
    }
}

/// The Rust compiler's version, as `rustc -vV` reports it: a bridge built
/// by another compiler is rebuilt. It runs in `dir`, where the build runs,
/// so rustup picks the toolchain the build uses (and the process's own
/// directory may be gone).
fn rust_compiler_version(dir: &Path) -> Result<String, String> {
    let output = Command::new("rustc").arg("-vV").current_dir(dir).output().map_err(|e| cannot_run("rustc", &e))?;
    if !output.status.success() {
        return Err(format!("rustc -vV failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What a path dependency's build depends on: every file under it but its
/// own build output, by name, size and modification time.
fn source_fingerprint(root: &Path, hasher: &mut blake3::Hasher) {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);
    files.sort();
    for (relative, size, modified) in files {
        hasher.update(relative.as_bytes());
        hasher.update(&size.to_le_bytes());
        hasher.update(&modified.to_le_bytes());
    }
}

fn collect_files(root: &Path, dir: &Path, files: &mut Vec<(String, u64, u128)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            collect_files(root, &path, files);
        } else {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            files.push((relative, meta.len(), modified));
        }
    }
}

/// Where the build with `key` keeps its library, for the JIT.
fn kept_library(dir: &Path, key: &str) -> PathBuf {
    dir.join("lib").join(dynamic_name(&format!("{CRATE}_{key}")))
}

/// Where the static build with `key` keeps its library, for an executable.
fn kept_static(dir: &Path, key: &str) -> PathBuf {
    dir.join("lib").join(format!("lib{CRATE}_{key}.a"))
}

/// The dependency library's name for dependencies of `deps_key`, which it
/// is linked as: a library of other dependencies is another library.
fn deps_stem(deps_key: &str) -> String {
    format!("{DEPS_CRATE}_{deps_key}")
}

/// Where the dependency library of `deps_key` is kept, which the adapters'
/// run path names.
fn kept_deps_dir(dir: &Path, deps_key: &str) -> PathBuf {
    dir.join("lib").join(format!("deps-{deps_key}"))
}

fn kept_deps(dir: &Path, deps_key: &str) -> PathBuf {
    kept_deps_dir(dir, deps_key).join(dynamic_name(&deps_stem(deps_key)))
}

fn dynamic_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

/// Copy `from` to `to` so that a reader never sees half a file.
fn copy_atomically(from: &Path, to: &Path) -> Result<(), String> {
    let partial = to.with_extension("partial");
    fs::copy(from, &partial).map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
    fs::rename(&partial, to).map_err(|e| format!("cannot write {}: {e}", to.display()))
}

/// A loaded bridge library: loaded for the life of the process, as values
/// of its types, functions it made and thread-locals it registered
/// destructors for (in code the adapters inline) outlive any one use.
pub struct LoadedBridge {
    _library: &'static libloading::Library,
}

/// Load `bridge`'s library into this process, its symbols visible to the
/// JIT, and hand it the runtime's table.
pub fn load(bridge: &Bridge) -> Result<LoadedBridge, String> {
    load_dependencies(&bridge.deps_lib)?;
    let library: &'static libloading::Library = Box::leak(Box::new(crate::session::load_dynamic_library(&bridge.dynamic_lib)?));
    let accepted = unsafe {
        let init: libloading::Symbol<unsafe extern "C" fn(*const clorus_interop::Api) -> bool> = library
            .get(b"clorus_bridge_init")
            .map_err(|e| format!("{} is no Rust bridge: {e}", bridge.dynamic_lib.display()))?;
        init(clorus_runtime::bridge::clorus_bridge_api())
    };
    if !accepted {
        return Err(format!(
            "{} was built for another Clorus runtime; delete it to rebuild",
            bridge.dynamic_lib.display()
        ));
    }
    // The newest, once it accepted the runtime: the libraries loaded before
    // forward their calls to it.
    clorus_runtime::bridge::loaded_bridge(Box::new(move |symbol| unsafe {
        library
            .get::<*const std::ffi::c_void>(symbol.as_bytes())
            .map(|adapter| *adapter)
            .unwrap_or(std::ptr::null())
    }));
    Ok(LoadedBridge { _library: library })
}

/// Load the dependency library at `path`, once per process: every bridge
/// library loaded after links this one. Another (the project's
/// dependencies changed as it ran) would be a second copy of each crate,
/// its statics and registrations included, so it is refused.
fn load_dependencies(path: &Path) -> Result<(), String> {
    static LOADED: std::sync::Mutex<Option<(PathBuf, libloading::Library)>> = std::sync::Mutex::new(None);
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    match &*loaded {
        Some((at, _)) if at == path => Ok(()),
        Some(_) => Err("the project's Rust dependencies changed since this program started: restart it to use them".to_string()),
        None => {
            *loaded = Some((path.to_path_buf(), crate::session::load_dynamic_library(path)?));
            Ok(())
        }
    }
}

/// The adapter for `call`: Rust source, one function exporting its symbol.
pub fn adapter_source(call: &clorus::RustCall) -> String {
    // A function the program writes in Rust, beside the adapter calling it.
    let inline = call.inline_module().unwrap_or_default();
    inline + &format!(
        "/// `{path}`, called with {arity} argument{s}.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn {symbol}({params}) -> clorus_interop::RawValue {{\n    \
         {forward}clorus_interop::call(|| {expression})\n}}\n",
        forward = forwarding(call),
        path = call.path,
        arity = call.arity,
        s = if call.arity == 1 { "" } else { "s" },
        symbol = call.symbol,
        params = parameters(call),
        expression = call_expression::<&str>(call, &[], &[]),
    )
}

/// The adapter for `call`, whose contract states its types (`item`): each
/// argument passed as its stated type, and the value it returns taken as
/// the stated one, so `rustc` checks the contract against the crate and a
/// generic function is called as the types say. Its types are named as in
/// the crate (`Counter` is `counters::Counter`): its items are in scope.
fn typed_adapter_source(call: &clorus::RustCall, item: &interface::Item) -> String {
    let root = call.path.split("::").next().unwrap_or_default();
    let (open, types): (Vec<usize>, Vec<String>) = match &item.params {
        Some(params) => ((1..=call.arity).collect(), params.clone()),
        None => (Vec::new(), Vec::new()),
    };
    let invoke = format!("{}({})", call.target(), arguments(&call.path, call.arity, &open, &types).join(", "));
    let expression = match &item.returns {
        Some(returns) => format!("{{ let value: {returns} = {invoke}; value }}"),
        None => invoke,
    };
    format!(
        "/// `{path}`, called with {arity} argument{s}, as `{at}` types it.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn {symbol}({params}) -> clorus_interop::RawValue {{\n    \
         {forward}clorus_interop::call(|| {{\n        #[allow(unused_imports)]\n        use {root}::*;\n        clorus_interop::returned!({expression})\n    }})\n}}\n",
        forward = forwarding(call),
        path = call.path,
        arity = call.arity,
        s = if call.arity == 1 { "" } else { "s" },
        at = item.at,
        symbol = call.symbol,
        params = parameters(call),
    )
}

/// A probe: the call as `probes_for` names it, as a function `rustc`
/// checks and no one calls.
/// Wrapped as the adapter is, so `rustc` infers what it does there.
fn probe_source<S: AsRef<str>>(name: &str, call: &clorus::RustCall, open: &[usize], types: &[S]) -> String {
    format!(
        "#[allow(dead_code, unused)]\nunsafe fn {name}({params}) -> clorus_interop::RawValue {{\n    \
         clorus_interop::call(|| {expression})\n}}\n",
        params = parameters(call),
        expression = call_expression(call, open, types),
    )
}

/// A generic call `rustc` settled: its adapter, and which arguments were
/// open and the types each accepted combination passes them as.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Resolved {
    source: String,
    open: Vec<usize>,
    types: Vec<Vec<String>>,
    /// The reifies it was probed with (their ways): with others, it is
    /// probed again.
    #[serde(default)]
    reified: Vec<String>,
    /// For a function used as a value, how many arguments it takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value_arity: Option<usize>,
}

/// What a program calls Rust through, for the length of a session: the
/// adapters it has called, the bridge they are built into, and every
/// bridge library loaded so far (kept loaded: values they made may live).
///
/// The adapters a project has called are kept in the bridge directory
/// (`calls.json`, `adapters.json`, `methods.json`), so the next run starts
/// with them: its first build is the last run's, found in the cache, and
/// Cargo does not run.
pub struct BridgeHost {
    dependencies: BTreeMap<String, RustDependency>,
    target: PathBuf,
    verbose: bool,
    /// Every call known, functions and methods: the project's earlier ones
    /// and this session's.
    calls: BTreeMap<String, clorus::RustCall>,
    /// The ones this session called: a failure in another is no error.
    called: BTreeSet<String>,
    /// Adapters probing settled (generic calls), by symbol.
    resolved: BTreeMap<String, Resolved>,
    /// What `rustc` settled of the program's methods (see `methods`).
    methods: methods::Methods,
    /// What `rustc` settled of the program's reifies of Rust traits (see
    /// `traits`).
    traits: traits::Traits,
    /// The reifies settled this session: one that fails to build is an
    /// error, where one settled before is settled again.
    settled_now: BTreeSet<String>,
    built: Option<Bridge>,
    loaded: Vec<LoadedBridge>,
    /// The dependencies' contracts (`.clri`): what a program may call.
    contracts: interface::Contracts,
}

impl BridgeHost {
    /// The host, calling only what `contracts` let a program call.
    pub fn with_contracts(mut self, contracts: interface::Contracts) -> Self {
        self.contracts = contracts;
        self
    }

    /// `call` as the bridge builds it: a function its crate's contract
    /// lists by another name calls it by its Rust name. None for one the
    /// contract does not list, or lists taking other arguments (an earlier
    /// run's, before the contract changed).
    fn effective(&self, call: &clorus::RustCall) -> Option<clorus::RustCall> {
        if call.is_method() || call.source.is_some() {
            return Some(call.clone());
        }
        match self.contracts.function(&call.path) {
            interface::Lookup::Free => Some(call.clone()),
            interface::Lookup::Listed(item) if item.params.as_ref().is_some_and(|p| p.len() != call.arity) => None,
            interface::Lookup::Listed(item) => {
                let root = call.path.split("::").next().unwrap_or_default();
                let mut call = call.clone();
                call.path = format!("{root}::{}", item.rust);
                Some(call)
            }
            interface::Lookup::Unlisted(_) => None,
        }
    }

    /// The contract's item for a function call, when it states types: what
    /// its adapter passes and returns.
    fn typed(&self, symbol: &str) -> Option<&interface::Item> {
        let call = self.calls.get(symbol)?;
        match self.contracts.function(&call.path) {
            interface::Lookup::Listed(item) if item.params.is_some() || item.returns.is_some() => Some(item),
            _ => None,
        }
    }

    /// A host for a project whose Rust dependencies are `dependencies`
    /// (paths absolute), building in `target`.
    pub fn new(dependencies: BTreeMap<String, RustDependency>, target: PathBuf, verbose: bool) -> Self {
        let calls = read_json::<Vec<clorus::RustCall>>(&calls_file(&target))
            .unwrap_or_default()
            .into_iter()
            .map(|call| (call.symbol.clone(), call))
            .collect();
        // What `rustc` settled, while what settled it is the same.
        let current = fs::read_to_string(settling_file(&target)).is_ok_and(|key| key == settling_key(&dependencies, &target));
        let (resolved, methods, traits) = if current {
            (
                read_json(&resolved_file(&target)).unwrap_or_default(),
                read_json(&methods::file(&target)).unwrap_or_default(),
                read_json(&traits::file(&target)).unwrap_or_default(),
            )
        } else {
            Default::default()
        };
        BridgeHost {
            dependencies,
            target,
            verbose,
            calls,
            called: Default::default(),
            resolved,
            methods,
            traits,
            settled_now: Default::default(),
            built: None,
            loaded: Vec::new(),
            contracts: Default::default(),
        }
    }

    /// The contract (`.clri` text) of the crate a dependency `name` names,
    /// from the calls the program made when it last ran: each function it
    /// calls, typed as `rustc` says it is (a generic one untyped, its types
    /// for the program to state), and each method by the type it is called
    /// on.
    pub fn interface_source(&self, name: &str) -> Result<String, String> {
        let root = name.replace('-', "_");
        let mut paths: Vec<&str> = self
            .calls
            .values()
            .filter(|c| !c.is_method() && c.source.is_none() && c.path.split("::").next() == Some(root.as_str()))
            .map(|c| c.path.as_str())
            .collect();
        paths.sort();
        paths.dedup();
        let methods = self.methods.called_on(&self.calls, &root);
        if paths.is_empty() && methods.is_empty() {
            return Err(format!(
                "no calls into {name} are recorded: run the program once, with no interface for {name}, so Clorus knows what it calls"
            ));
        }
        // What `rustc` says each function is: a `()` it is not. In a module
        // of its own, where nothing else is imported, so `rustc` names types
        // as briefly as it can (`String`).
        let spec = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let name = format!("clorus_signature_{i}");
                (name.clone(), format!("#[allow(dead_code)]\nmod {name} {{\n    fn signature() {{ let _: () = ::{path}; }}\n}}\n"))
            })
            .collect();
        crate::status::status("Checking", format!("{} function{} of {name}", paths.len(), if paths.len() == 1 { "" } else { "s" }));
        let said = check(&spec, &probes, &self.target)?;
        let mut functions = Vec::new();
        let mut types: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (i, path) in paths.iter().enumerate() {
            let signature = said.get(&format!("clorus_signature_{i}")).and_then(|r| interface::signature(&r.said));
            let rest = &path[root.len() + 2..];
            match rest.rsplit_once("::") {
                Some((ty, function)) => types.entry(ty.to_string()).or_default().push(interface::function_item(function, signature.as_ref())),
                None => functions.push(interface::function_item(rest, signature.as_ref())),
            }
        }
        for (ty, called) in &methods {
            let items = types.entry(ty.clone()).or_default();
            items.extend(called.iter().map(|method| format!("(method {method})")));
        }
        Ok(interface::source(name, &functions, &types))
    }

    /// The bridge last built.
    pub fn built(&self) -> Option<&Bridge> {
        self.built.as_ref()
    }

    /// The bridge as a static library, for an executable to link: built for
    /// the calls of the bridge last built, if one was.
    pub fn static_library(&self) -> Result<Option<PathBuf>, String> {
        if self.built.is_none() {
            return Ok(None);
        }
        build_static(&self.spec(), &self.target).map(Some).map_err(|e| e.to_string())
    }

    /// The function calls the bridge builds, as it builds them (see
    /// `effective`).
    fn functions(&self) -> impl Iterator<Item = clorus::RustCall> + '_ {
        self.calls.values().filter(|call| !call.is_method() && !call.is_reified()).filter_map(|call| self.effective(call))
    }

    /// How `call`'s open arguments may be passed, as `rustc` said of it:
    /// its closures that say what they return, also returning that.
    fn passing_for(&self, call: &clorus::RustCall, rejected: &Rejected, reified: &[String], data: bool) -> Passing {
        let returns = returns::ways(call, &rejected.wrapped, |returned| self.returned_exprs(returned));
        Passing { returns, ..rejected.passing(reified, data) }
    }

    /// The ways an argument can be a reify of the program's (see
    /// `traits::ways`): those settled.
    fn reified_ways(&self) -> Vec<String> {
        traits::ways(&self.settled_reifies().into_iter().map(|(call, _)| call.path.clone()).collect::<Vec<_>>())
    }

    /// The reifies settled, with what is settled of each.
    fn settled_reifies(&self) -> Vec<(&clorus::RustCall, &traits::Settled)> {
        self.calls
            .values()
            .filter(|call| call.is_reified())
            .filter_map(|call| Some((call, self.traits.settled.get(&call.symbol)?)))
            .collect()
    }

    /// Settle the reifies this session made that are not settled, in one
    /// check: what each trait's impl is written from. A reify that cannot
    /// implement its trait is an error, at the reify.
    fn settle_traits(&mut self) -> Result<(), Vec<clorus::RustCallError>> {
        let bare = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let unsettled: Vec<clorus::RustCall> = self
            .calls
            .values()
            .filter(|call| call.is_reified() && self.called.contains(&call.symbol) && !self.traits.settled.contains_key(&call.symbol))
            .cloned()
            .collect();
        if unsettled.is_empty() {
            return Ok(());
        }
        let probes: BTreeMap<String, String> = unsettled.iter().map(traits::probe_source).collect();
        crate::status::status("Checking", format!("Rust traits the program reifies ({})", unsettled.len()));
        let said = check(&bare, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let mut errors = Vec::new();
        for call in &unsettled {
            let (name, _) = traits::probe_source(call);
            let said = said.get(&name).map(|r| r.said.as_str()).unwrap_or_default();
            match traits::settle(call, said) {
                Ok(settled) => {
                    self.traits.settled.insert(call.symbol.clone(), settled);
                    self.settled_now.insert(call.symbol.clone());
                }
                Err(message) => {
                    self.calls.remove(&call.symbol);
                    errors.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
        }
        // Reifies of one trait hinting a method's `impl Trait` differently.
        let mut by_trait: BTreeMap<&str, Vec<(&clorus::RustCall, &traits::Settled)>> = BTreeMap::new();
        for (call, settled) in self.settled_reifies() {
            by_trait.entry(&call.path).or_default().push((call, settled));
        }
        let conflicting: Vec<(String, String)> = by_trait.values().filter_map(|reifies| traits::conflicts(reifies)).collect();
        for (symbol, message) in conflicting {
            self.calls.remove(&symbol);
            self.traits.settled.remove(&symbol);
            errors.push(clorus::RustCallError { symbol: Some(symbol), message });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            self.remember();
            Err(errors)
        }
    }

    /// The program's Rust functions used as values, settled: how many
    /// arguments each takes, which `rustc` says, makes its adapter (see
    /// `values`), held as a settled function's is.
    fn settle_values(&mut self) -> Result<(), Vec<clorus::RustCallError>> {
        let unsettled: Vec<clorus::RustCall> = self
            .calls
            .values()
            .filter(|call| call.value && !self.resolved.contains_key(&call.symbol))
            .cloned()
            .collect();
        if unsettled.is_empty() {
            return Ok(());
        }
        let bare = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = unsettled.iter().map(values::probe_source).collect();
        crate::status::status("Checking", format!("Rust functions used as values ({})", unsettled.len()));
        let said = check(&bare, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let ways = self.reified_ways();
        let mut errors = Vec::new();
        for call in &unsettled {
            let (name, _) = values::probe_source(call);
            let said = said.get(&name).map(|r| r.said.as_str()).unwrap_or_default();
            match values::settle(call, said) {
                Ok(arity) => {
                    let source = values::source(call, arity);
                    let resolved = Resolved { source, open: Vec::new(), types: vec![Vec::new()], reified: ways.clone(), value_arity: Some(arity) };
                    self.resolved.insert(call.symbol.clone(), resolved);
                }
                Err(message) => {
                    self.calls.remove(&call.symbol);
                    errors.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            self.remember();
            Err(errors)
        }
    }

    /// Build `new` calls, with every one known, into a bridge, and load it.
    /// An earlier run's adapter that no longer compiles (its crate changed
    /// or went) is dropped; one this session calls is an error, naming the
    /// call and saying what `rustc` said. A method alone builds nothing: it
    /// is only ever called on a value a function returned.
    pub fn add(&mut self, new: &[clorus::RustCall]) -> Result<(), Vec<clorus::RustCallError>> {
        let strangers: Vec<clorus::RustCallError> = new
            .iter()
            .filter_map(|call| {
                let root = crate_of(call)?;
                (!self.dependencies.keys().any(|name| name.replace('-', "_") == root)).then(|| clorus::RustCallError {
                    symbol: Some(call.symbol.clone()),
                    message: format!(
                        "{} cannot be called: `{root}` is not a Rust dependency of this project; add it with `clorus add {root}`",
                        call.path
                    ),
                })
            })
            .collect();
        // What a contract does not list, or lists taking other arguments.
        let refused: Vec<clorus::RustCallError> = new
            .iter()
            .filter(|call| !call.is_method() && call.source.is_none() && !call.is_reified())
            .filter_map(|call| {
                let message = match self.contracts.function(&call.path) {
                    interface::Lookup::Unlisted(message) => message,
                    interface::Lookup::Listed(item) => match &item.params {
                        Some(params) if params.len() != call.arity && !call.value => format!(
                            "{} takes {} argument{}, as {} says, not {}",
                            call.path,
                            params.len(),
                            if params.len() == 1 { "" } else { "s" },
                            item.at,
                            call.arity
                        ),
                        _ => return None,
                    },
                    interface::Lookup::Free => return None,
                };
                Some(clorus::RustCallError { symbol: Some(call.symbol.clone()), message })
            })
            .collect();
        if !strangers.is_empty() || !refused.is_empty() {
            return Err(strangers.into_iter().chain(refused).collect());
        }
        for call in new {
            self.called.insert(call.symbol.clone());
            // Kept as settled: where its generic arguments go.
            self.calls.entry(call.symbol.clone()).or_insert_with(|| call.clone());
        }
        if self.functions().next().is_none() {
            // Nothing to build, and nothing written: a program that calls
            // no Rust function leaves no bridge behind.
            return Ok(());
        }
        // Clojure's functions on whatever Rust values the program has.
        for call in clorus::RustCall::clojure_functions() {
            self.calls.entry(call.symbol.clone()).or_insert(call);
        }
        // The program's reifies, settled; a call probed with others is
        // probed again, as each is a way of passing an argument.
        self.settle_traits()?;
        let ways = self.reified_ways();
        self.resolved.retain(|_, resolved| resolved.reified == ways);
        self.settle_values()?;
        let bridge = loop {
            let bridge = self.build_functions()?;
            let before = lib_rs(&self.spec(), Uses::default()).0;
            self.settle_methods().map_err(|e| vec![e.into()])?;
            if lib_rs(&self.spec(), Uses::default()).0 == before {
                break bridge;
            }
        };
        self.remember();
        if self.built.as_ref().map(|b| &b.dynamic_lib) != Some(&bridge.dynamic_lib) {
            self.loaded.push(load(&bridge).map_err(|e| vec![e.into()])?);
        }
        self.built = Some(bridge);
        Ok(())
    }

    /// Build the bridge, settling generic calls and dropping what no
    /// longer compiles, until it builds.
    fn build_functions(&mut self) -> Result<Bridge, Vec<clorus::RustCallError>> {
        loop {
            let spec = self.spec();
            let error = match build(&spec, &self.target, self.verbose) {
                Ok(bridge) => return Ok(bridge),
                Err(error) if error.adapters.is_empty() => return Err(vec![error.to_string().into()]),
                Err(error) => error,
            };
            // A trait's enum that does not build is its reifies' error: as
            // if each of their impls did not.
            let mut adapters = error.adapters.clone();
            for (symbol, rejected) in &error.adapters {
                let reifies: Vec<String> = self
                    .settled_reifies()
                    .iter()
                    .filter(|(call, _)| traits::trait_symbol(&call.path) == *symbol)
                    .map(|(call, _)| call.symbol.clone())
                    .collect();
                if !reifies.is_empty() {
                    adapters.remove(symbol);
                    for reify in reifies {
                        adapters.entry(reify).or_insert_with(|| rejected.clone());
                    }
                }
            }
            let error = BuildError { adapters, report: error.report };
            // A method's entry the build rejects is one Clorus cannot call,
            // saying why: never settled again, so this ends.
            for (symbol, rejected) in &error.adapters {
                if !self.calls.contains_key(symbol) {
                    self.methods.refuse(symbol, &self.calls, &rejected.said);
                }
            }
            let mut ours = Vec::new();
            let mut to_probe = Vec::new();
            let generic = self.generic_parameters(&error.adapters);
            // With serde, a call whose caller chooses the type it returns
            // (`from_str::<T>`) is probed with its value as Clorus data.
            let data = Uses::in_target(&self.target).serde;
            for (symbol, rejected) in &error.adapters {
                // A call whose types `rustc` cannot tell, without saying of
                // which argument (a closure's return type, say): its
                // generic parameters are.
                let mut rejected = rejected.clone();
                if rejected.passed().is_empty() {
                    rejected.open.extend(generic.get(symbol).into_iter().flatten());
                }
                let rejected = &rejected;
                let Some(call) = self.calls.get(symbol).cloned() else { continue };
                let mine = self.called.contains(symbol);
                if let Some((argument, ty)) = rejected.pointers.iter().next() {
                    self.calls.remove(symbol);
                    ours.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message: takes_pointer(&call, *argument, ty) });
                    continue;
                }
                // A reify's impl that does not build: settled again when it
                // was settled before (its crate changed), else an error.
                if call.is_reified() {
                    self.traits.settled.remove(symbol);
                    if !self.settled_now.contains(symbol) {
                        if mine {
                            self.settle_traits()?;
                        }
                        continue;
                    }
                    self.calls.remove(symbol);
                    ours.push(clorus::RustCallError {
                        symbol: Some(call.symbol.clone()),
                        message: format!("this reify cannot implement {}: {}", call.path, rejected.said),
                    });
                    continue;
                }
                // Generic arguments `rustc` rejects on a type go on its
                // function instead (`Point::convert::<f64>`), once.
                if !call.types.is_empty() && call.of_a_type() && !call.generics_on_function {
                    self.calls.get_mut(symbol).expect("just found").generics_on_function = true;
                    self.resolved.remove(symbol);
                    continue;
                }
                let typed = self.typed(symbol).cloned();
                if mine && call.source.is_none() && typed.is_none() && (data || !rejected.passed().is_empty()) && !self.resolved.contains_key(symbol) {
                    let Some(call) = self.effective(&call) else { continue };
                    to_probe.push((call, rejected.clone()));
                    continue;
                }
                self.calls.remove(symbol);
                self.resolved.remove(symbol);
                if mine {
                    let message = match (call.inline_name(), &typed) {
                        (Some(name), _) => format!("the Rust of {name} does not compile: {}", rejected.said_with_code),
                        (None, Some(item)) => format!(
                            "{} does not match ({}) in {}: {}",
                            call.path,
                            item.signature(),
                            item.at,
                            rejected.said
                        ),
                        (None, None) => cannot_call(&call, &rejected.said),
                    };
                    ours.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
            if !ours.is_empty() {
                self.remember();
                return Err(ours);
            }
            if !to_probe.is_empty() {
                self.probe(&spec, &to_probe)?;
            }
        }
    }

    /// The generic parameters of each function call `rejected` for types
    /// `rustc` could not tell, without naming an argument: from what
    /// `rustc` says each function is, all in one check.
    fn generic_parameters(&self, rejected: &BTreeMap<String, Rejected>) -> BTreeMap<String, Vec<usize>> {
        let uninferred: Vec<&clorus::RustCall> = rejected
            .iter()
            .filter(|(symbol, r)| {
                r.passed().is_empty()
                    && r.codes.iter().any(|c| c == "E0282" || c == "E0283")
                    && self.called.contains(*symbol)
                    && !self.resolved.contains_key(*symbol)
            })
            .filter_map(|(symbol, _)| self.calls.get(symbol))
            .filter(|call| call.arity > 0 && call.source.is_none() && !call.is_method())
            .collect();
        if uninferred.is_empty() {
            return BTreeMap::new();
        }
        let spec = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = uninferred
            .iter()
            .map(|call| {
                let name = format!("{}_generic", call.symbol);
                (name.clone(), format!("#[allow(dead_code)]\nmod {name} {{\n    fn signature() {{ let _: () = ::{}; }}\n}}\n", call.target()))
            })
            .collect();
        let Ok(said) = check(&spec, &probes, &self.target) else { return BTreeMap::new() };
        uninferred
            .iter()
            .map(|call| {
                let open = said.get(&format!("{}_generic", call.symbol)).map(|r| interface::generic_parameters(&r.said)).unwrap_or_default();
                (call.symbol.clone(), open.into_iter().filter(|p| *p <= call.arity).collect())
            })
            .collect()
    }

    fn spec(&self) -> BridgeSpec {
        let mut adapters: BTreeMap<String, String> = self
            .functions()
            .map(|c| {
                let source = match (self.resolved.get(&c.symbol), self.typed(&c.symbol)) {
                    (Some(resolved), _) => resolved.source.clone(),
                    (None, Some(item)) => typed_adapter_source(&c, item),
                    (None, None) => adapter_source(&c),
                };
                (c.symbol.clone(), source)
            })
            .collect();
        // The impls of the program's reifies, and the enum of each trait's,
        // beside the adapters passing them.
        let mut by_trait: BTreeMap<&str, Vec<(&clorus::RustCall, &traits::Settled)>> = BTreeMap::new();
        for (call, settled) in self.settled_reifies() {
            adapters.insert(call.symbol.clone(), traits::impl_source(call, settled));
            by_trait.entry(&call.path).or_default().push((call, settled));
        }
        for (path, reifies) in by_trait {
            adapters.insert(traits::trait_symbol(path), traits::trait_source(path, &reifies));
        }
        let (entries, registrations) = self.methods.entries(&self.calls, &self.contracts);
        if let Some(guard) = self.contracts.guard_source() {
            adapters.insert("clorus_contract_refuses".to_string(), guard);
        }
        adapters.extend(entries);
        BridgeSpec { dependencies: self.dependencies.clone(), adapters, registrations }
    }

    /// The function adapters alone (with the reifies' impls and their
    /// traits' enums, which they pass), for checks of what is not built yet.
    fn function_spec(&self) -> BridgeSpec {
        let mut spec = self.spec();
        let enums: BTreeSet<String> = self.settled_reifies().iter().map(|(call, _)| traits::trait_symbol(&call.path)).collect();
        spec.adapters.retain(|symbol, _| self.calls.contains_key(symbol) || enums.contains(symbol));
        spec.registrations.clear();
        spec
    }

    /// Each function call, with the types its open arguments are passed as
    /// in each way it is called: what names the types it returns.
    fn function_calls(&self) -> Vec<(clorus::RustCall, Vec<usize>, Vec<Vec<String>>)> {
        self.functions()
            .map(|call| match (self.resolved.get(&call.symbol), self.typed(&call.symbol).and_then(|item| item.params.clone())) {
                // A function used as a value returns what a call of it does.
                (Some(Resolved { value_arity: Some(arity), .. }), _) => (clorus::RustCall::function(&call.path, *arity), Vec::new(), vec![Vec::new()]),
                (Some(resolved), _) => (call.clone(), resolved.open.clone(), resolved.types.clone()),
                // As its contract types it.
                (None, Some(params)) => (call.clone(), (1..=call.arity).collect(), vec![params]),
                (None, None) => (call.clone(), Vec::new(), vec![Vec::new()]),
            })
            .collect()
    }

    /// Settle generic calls by asking `rustc`, once for all of them, which
    /// types each open argument accepts, and generate adapters that pass a
    /// value as the type its kind can be. A call no type settles is an
    /// error.
    fn probe(&mut self, spec: &BridgeSpec, calls: &[(clorus::RustCall, Rejected)]) -> Result<(), Vec<clorus::RustCallError>> {
        const MOST_OPEN: usize = 2;
        let reified = self.reified_ways();
        let data = Uses::in_target(&self.target).serde;
        let mut probes = BTreeMap::new();
        for (call, rejected) in calls {
            let open = rejected.passed();
            if rejected.open.len() > MOST_OPEN {
                return Err(vec![clorus::RustCallError { symbol: Some(call.symbol.clone()), message: cannot_call(call, &rejected.said) }]);
            }
            for (name, _, types) in probes_for(call, &open, &self.passing_for(call, rejected, &reified, data)) {
                probes.insert(name.clone(), probe_source(&name, call, &open, &types));
            }
        }
        // The adapters that build, beside the probes, so the check sees
        // the same crate.
        let mut beside = spec.clone();
        beside.adapters.retain(|symbol, _| !calls.iter().any(|(c, _)| &c.symbol == symbol));
        crate::status::status("Checking", format!("Rust calls generic in their arguments ({})", calls.len()));
        let rejected = check(&beside, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let accepted: BTreeSet<String> = probes.keys().filter(|name| !rejected.contains_key(*name)).cloned().collect();
        for (call, rejected) in calls {
            let open = rejected.passed();
            match dispatching_adapter(call, &open, &self.passing_for(call, rejected, &reified, data), &accepted) {
                Some((source, types)) => {
                    self.resolved.insert(call.symbol.clone(), Resolved { source, open, types, reified: reified.clone(), value_arity: None });
                }
                None => {
                    self.calls.remove(&call.symbol);
                    self.remember();
                    return Err(vec![clorus::RustCallError { symbol: Some(call.symbol.clone()), message: cannot_call(call, &rejected.said) }]);
                }
            }
        }
        self.remember();
        Ok(())
    }

    fn remember(&self) {
        let calls: Vec<&clorus::RustCall> = self.calls.values().collect();
        let _ = fs::create_dir_all(bridge_dir(&self.target));
        write_json(&calls_file(&self.target), &calls);
        write_json(&resolved_file(&self.target), &self.resolved);
        write_json(&methods::file(&self.target), &self.methods);
        write_json(&traits::file(&self.target), &self.traits);
        let _ = fs::write(settling_file(&self.target), settling_key(&self.dependencies, &self.target));
    }
}

/// What the saved settling was made by: this Clorus (its executable,
/// which a build or install replaces), the crates (`Cargo.lock`) and local
/// crates' sources. Another settles again: a newer Clorus may pass a value
/// another way, a changed crate may take other types.
fn settling_key(dependencies: &BTreeMap<String, RustDependency>, target: &Path) -> String {
    let mut hasher = blake3::Hasher::new();
    let executable = std::env::current_exe().and_then(fs::metadata);
    if let Ok(executable) = executable {
        hasher.update(format!("clorus {} {:?}\n", executable.len(), executable.modified().ok()).as_bytes());
    }
    if let Ok(lock) = fs::read(bridge_dir(target).join("Cargo.lock")) {
        hasher.update(&lock);
    }
    for (name, dependency) in dependencies {
        if let Some(path) = dependency.get_path() {
            hasher.update(name.as_bytes());
            source_fingerprint(Path::new(path), &mut hasher);
        }
    }
    hasher.finalize().to_hex()[..16].to_string()
}

fn settling_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("settled-by")
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let _ = fs::write(path, text);
    }
}

/// The crate a function call's path names, unless it is one every Rust
/// program has (`std`, `core`, `alloc`), or the call is a method or of a
/// function the program writes in Rust.
fn crate_of(call: &clorus::RustCall) -> Option<&str> {
    if call.is_method() || call.is_clojure_function() || call.source.is_some() {
        return None;
    }
    let root = call.path.split("::").next()?;
    (!matches!(root, "std" | "core" | "alloc")).then_some(root)
}

fn cannot_call(call: &clorus::RustCall, said: &str) -> String {
    format!("{} cannot be called with {} argument{}: {said}", call.path, call.arity, if call.arity == 1 { "" } else { "s" })
}

fn calls_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("calls.json")
}

fn resolved_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("adapters.json")
}

#[cfg(test)]
mod tests {
    use super::*;


    /// An error at one argument may hide another's: the probes passing the
    /// first as it takes find the second, which is settled with it.
    #[test]
    fn probes_finding_another_argument_widen_what_is_settled() {
        let first = Rejected { open: BTreeSet::from([1]), ..Rejected::default() };
        let closure = Rejected { open: BTreeSet::from([2]), ..Rejected::default() };
        let wider = first.widened([&first, &closure]).expect("argument 2 found");
        assert_eq!(wider.passed(), vec![1, 2]);
        // Nothing new: nothing to probe again.
        assert!(wider.widened([&first, &closure]).is_none());
        // A copy stays a copy.
        let copied = Rejected { copied: BTreeSet::from([1]), ..Rejected::default() };
        assert_eq!(copied.widened([&first]), None);
    }

    /// A method of a trait not in scope: `rustc`'s E0599, whose help
    /// suggests the import, as cargo's JSON gives it.
    #[test]
    fn the_traits_rustc_suggests_importing_are_kept() {
        let diagnostic = serde_json::json!({
            "reason": "compiler-message",
            "message": {
                "level": "error",
                "message": "no method named `bg` found for struct `Div` in the current scope",
                "code": { "code": "E0599" },
                "spans": [{ "file_name": "src/lib.rs", "is_primary": true, "line_start": 3, "byte_start": 0, "label": null, "text": [] }],
                "children": [
                    { "level": "help", "message": "items from traits can only be used if the trait is in scope", "spans": [] },
                    { "level": "help", "message": "trait `Styled` which provides `bg` is implemented but not in scope; perhaps you want to import it",
                      "spans": [
                          { "suggested_replacement": "use gpui::Styled;\n" },
                          { "suggested_replacement": "use gpui::Styled;\n" }
                      ] },
                    { "level": "help", "message": "there is a method `b` with a similar name", "spans": [{ "suggested_replacement": "b" }] }
                ]
            }
        });
        let lines = vec![(1, 5, "e_t5_exists".to_string())];
        let error = rejected(&diagnostic.to_string(), "", "", &lines);
        let said = &error.adapters["e_t5_exists"];
        assert_eq!(said.imports, vec!["gpui::Styled".to_string()]);
        assert_eq!(said.codes, BTreeSet::from(["E0599".to_string()]));
        assert!(said.said.contains("perhaps you want to import it"), "{}", said.said);
    }
    #[test]
    fn a_function_is_passed_as_a_closure_of_the_shape_rust_takes() {
        // Its parameters' and return types are the bound's; or it returns
        // the Clorus value, where the bound leaves that open.
        assert_eq!(
            closure("f", &format!("{CLOSURE}2")),
            "{ let function: clorus_interop::Function = f; move |x1, x2| { clorus_interop::called!(function, x1, x2) } }"
        );
        assert_eq!(
            closure("f", &format!("{CLOSURE}0{RETURNING_VALUE}")),
            "{ let function: clorus_interop::Function = f; move || -> clorus_interop::Owned { clorus_interop::called!(function) } }"
        );
        // Returning a future for `Fn(T) -> Fut`; async, for `AsyncFn(T) -> U`.
        let callback = "clorus_interop::callback_future(function.clone(), vec![clorus_interop::callback_arg(clorus_interop::arg_of!(x1))])";
        assert_eq!(
            closure("f", &format!("{CLOSURE}1{RETURNING_FUTURE}")),
            format!("{{ let function: clorus_interop::Function = f; move |x1| {callback} }}")
        );
        assert_eq!(
            closure("f", &format!("{CLOSURE}1{ASYNC}")),
            format!("{{ let function: clorus_interop::Function = f; async move |x1| {callback}.await }}")
        );
        // An open argument is tried as each shape, beside the values it can be.
        let ways: Vec<String> = combinations(&[1], &Passing::default()).into_iter().map(|(_, t)| t[0].clone()).collect();
        assert!(ways.contains(&"i64".to_string()) && ways.contains(&format!("{CLOSURE}3")) && ways.contains(&format!("{CLOSURE}1{RETURNING_VALUE}")));
        assert!(ways.contains(&format!("{CLOSURE}2{RETURNING_FUTURE}")) && ways.contains(&format!("{CLOSURE}0{ASYNC}")));
        // As an argument: the function the value is, then the closure.
        let args = arguments("geo::twice", 2, &[1], &[format!("{CLOSURE}1")]);
        assert!(args[0].starts_with("{ let function: clorus_interop::Function = clorus_interop::arg_at(&clorus_interop::Arg::new(a1, 1, \"geo::twice\"))?;"), "{}", args[0]);
        assert_eq!(args[1], "clorus_interop::arg_at(&clorus_interop::Arg::new(a2, 2, \"geo::twice\"))?");
    }

    #[test]
    fn a_closure_in_a_box_or_behind_a_reference_is_wrapped_so() {
        // The wrapper of each closure trait object rustc may name.
        assert_eq!(closure_wrapper("Box<dyn Fn(i64) -> i64>"), Some("box"));
        assert_eq!(closure_wrapper("std::boxed::Box<dyn FnMut(i64) + Send + Sync>"), Some("box"));
        assert_eq!(closure_wrapper("Arc<dyn Fn(&str) -> bool + Send + Sync>"), Some("arc"));
        assert_eq!(closure_wrapper("std::rc::Rc<dyn FnOnce()>"), Some("rc"));
        assert_eq!(closure_wrapper("&dyn Fn(f64) -> f64"), Some("ref"));
        assert_eq!(closure_wrapper("&'a dyn for<'b> Fn(&'b str)"), Some("ref"));
        assert_eq!(closure_wrapper("&mut dyn FnMut(u8)"), Some("mut"));
        // Any other trait object, or a closure that is not one, is not.
        assert_eq!(closure_wrapper("Box<dyn Shape>"), None);
        assert_eq!(closure_wrapper("&dyn Shape"), None);
        assert_eq!(closure_wrapper("Box<i64>"), None);
        assert_eq!(closure_wrapper("fn(i64) -> i64"), None);
        assert!(is_fn_pointer("fn(i64) -> i64") && is_fn_pointer("unsafe extern \"C\" fn(u8)") && is_fn_pointer("for<'a> fn(&'a str)"));
        assert!(!is_fn_pointer("Box<dyn Fn(i64)>") && !is_fn_pointer("fnord"));
        // As rustc names one it cannot pass.
        let said = "the trait bound `Box<dyn Fn(i64) -> i64>: FromArg<'_>` is not satisfied";
        assert_eq!(unsatisfied_type(said).and_then(closure_wrapper), Some("box"));
        // Its closures are wrapped, of the plain shapes only.
        let passing = Passing { wrapped: BTreeMap::from([(1, "box")]), ..Passing::default() };
        let ways: Vec<String> = combinations(&[1], &passing).into_iter().map(|(_, t)| t[0].clone()).collect();
        assert!(ways.contains(&format!("{CLOSURE}box:1")) && ways.contains(&format!("{CLOSURE}box:0{RETURNING_VALUE}")));
        assert!(!ways.iter().any(|w| w == &format!("{CLOSURE}1") || w.ends_with(ASYNC) || w.ends_with(RETURNING_FUTURE)));
        assert!(ways.contains(&format!("{CLOSURE}box:1{RETURNING_PINNED}")));
        let pinned = closure("f", &format!("{CLOSURE}1{RETURNING_PINNED}"));
        assert!(pinned.contains("move |x1| Box::pin(clorus_interop::callback_future(function.clone(), vec!["), "{pinned}");
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}box:1")), format!("Box::new({})", closure("f", &format!("{CLOSURE}1"))));
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}mut:0")), format!("&mut {}", closure("f", &format!("{CLOSURE}0"))));
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}2")), closure("f", &format!("{CLOSURE}2")));
        // Read back from accepted types, as a settled method's entry is.
        let accepted = vec![vec!["i64".to_string(), format!("{CLOSURE}arc:2")]];
        assert_eq!(wrapped_among(&[1, 3], &accepted), BTreeMap::from([(3, "arc")]));
    }

    #[test]
    fn a_generic_argument_is_tried_as_the_types_rustc_names() {
        let said = "the trait bound `Point: From<!>` is not satisfied\n\
                    help: for that trait implementation, expected `(f64, f64)`, found `!`\n\
                    expected `f64`, found `!`; expected `&str`; expected `_`";
        // Not `!` or `_`, not one `PASSED_AS` tries anyway, not a reference.
        assert_eq!(named_types(said), vec!["(f64, f64)".to_string()]);
        let open = [1];
        let ways = combinations(&open, &Passing { named: named_types(said), ..Passing::default() });
        let named: Vec<(&str, &str)> =
            ways.iter().filter(|(k, _)| !["String", "Long", "Double", "Bool", CALLABLE.0].contains(&k[0])).map(|(k, t)| (k[0], t[0].as_str())).collect();
        assert_eq!(named, vec![(ANY_KIND, "(f64, f64)"), ("Handle", "<copy>:(f64, f64)")]);
        // A named type takes any kind of value; a copy, a handle's value.
        let args = arguments("geo::Point::from", 1, &open, &["<copy>:Point"]);
        assert_eq!(args, vec![format!("clorus_interop::cloned::<Point>(&{ARG_NEW}1, 1, \"geo::Point::from\"))?")]);
        assert_eq!(named_among(&[vec!["<copy>:Point".to_string()], vec!["i64".to_string()]]), vec!["Point".to_string()]);
        let body = dispatching_body("f", &open, &[Arm { kinds: vec![ANY_KIND], types: vec!["Point".into()], expression: "call()".into() }]);
        assert!(body.contains("(_,) => call(),"), "{body}");
    }

    fn path_crate(dir: &Path, source: &str) -> RustDependency {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"geometry\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        fs::write(dir.join("src/lib.rs"), source).unwrap();
        RustDependency::from_spec(toml::Value::Table(
            [("path".to_string(), toml::Value::String(dir.to_string_lossy().into_owned()))].into_iter().collect(),
        ))
        .unwrap()
    }

    const ADAPTER: &str = r#"
#[no_mangle]
pub unsafe extern "C" fn clorus_test_area(w: clorus_interop::RawValue, h: clorus_interop::RawValue) -> clorus_interop::RawValue {
    clorus_interop::call(|| {
        use clorus_interop::IntoClorus;
        geometry::area(clorus_interop::arg(w)?, clorus_interop::arg(h)?).into_clorus()
    })
}
"#;

    type Adapter = unsafe extern "C" fn(clorus_interop::RawValue, clorus_interop::RawValue) -> clorus_interop::RawValue;

    /// Run the test `name`'s `body` in a process of its own, as a test
    /// loading a bridge must: a process loads one project's dependency
    /// library (see `load_dependencies`), and a test's project is its own.
    /// The test binary runs again for this one test.
    fn in_own_process(name: &str, body: impl FnOnce()) {
        const CHILD: &str = "CLORUS_BRIDGE_TEST_PROCESS";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return body();
        }
        let test = format!("{}::{name}", module_path!().split_once("::").map_or(module_path!(), |(_, path)| path));
        let output = Command::new(std::env::current_exe().unwrap())
            .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, name)
            .output()
            .expect("the test binary runs again");
        let printed = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && printed.contains("1 passed"), "{test}, in a process of its own:\n{printed}");
    }

    fn call(bridge: &Bridge, w: i64, h: i64) -> i64 {
        let _loaded = load(bridge).expect("the bridge loads");
        let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
        let adapter: libloading::Symbol<Adapter> = unsafe { library.get(b"clorus_test_area") }.unwrap();
        let (w, h) = (clorus_runtime::value::Value::long(w), clorus_runtime::value::Value::long(h));
        let raw = |v: *mut clorus_runtime::value::Value| clorus_interop::RawValue(v as *mut std::ffi::c_void);
        let result = unsafe { adapter(raw(w), raw(h)) }.0 as *mut clorus_runtime::value::Value;
        assert_eq!(unsafe { clorus_runtime::value::tag_of(result) }, clorus_runtime::value::ValueTag::Long);
        let n = unsafe { clorus_runtime::value::long_of(result) };
        for v in [w, h, result] {
            clorus_runtime::value::clorus_release(v);
        }
        n
    }

    #[test]
    fn builds_once_then_reuses_the_library_until_a_source_changes() {
        in_own_process("builds_once_then_reuses_the_library_until_a_source_changes", builds_once_then_reuses);
    }

    fn builds_once_then_reuses() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("clorus_test_area".into(), ADAPTER.into());
        let target = dir.path().join("target");

        let first = build(&spec, &target, false).expect("the bridge builds");
        assert!(first.built);
        assert_eq!(call(&first, 6, 7), 42);

        let again = build(&spec, &target, false).unwrap();
        assert!(!again.built, "nothing changed: Cargo is not run");
        assert_eq!(again, Bridge { built: false, ..first.clone() });

        // The adapters change: rebuilt, beside the first, on its crates.
        spec.adapters.insert("clorus_test_other".into(), ADAPTER.replace("clorus_test_area", "clorus_test_other"));
        let more = build(&spec, &target, false).unwrap();
        assert!(more.built && more.dynamic_lib != first.dynamic_lib && more.deps_lib == first.deps_lib);
        assert!(first.dynamic_lib.is_file(), "the first library is kept for whoever loaded it");
        assert_eq!(call(&more, 6, 7), 42);

        // The path dependency's source changes: its crates are another
        // library, which a process that loaded the first one refuses.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.path().join("geometry/src/lib.rs"), "pub fn area(w: i64, h: i64) -> i64 { w * h * 2 }\n").unwrap();
        let changed = build(&spec, &target, false).unwrap();
        assert!(changed.built && changed.deps_lib != first.deps_lib);
        let refused = load(&changed).err().expect("another dependency library is refused");
        assert!(refused.contains("restart it to use them"), "{refused}");
    }

    /// `value` printed as `pr-str` prints it; released.
    fn printed(value: *mut clorus_runtime::value::Value) -> String {
        let text = clorus_runtime::string::clorus_pr_str(value);
        let printed = unsafe { (*text).as_string().to_string() };
        clorus_runtime::value::clorus_release(text);
        clorus_runtime::value::clorus_release(value);
        printed
    }

    /// Call `call`'s adapter in the bridge `host` built last, with `args`
    /// (released after), and print what it returns.
    fn call_through(host: &BridgeHost, call: &clorus::RustCall, args: Vec<*mut clorus_runtime::value::Value>) -> String {
        let bridge = host.built().expect("built");
        let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
        let raw = |v: *mut clorus_runtime::value::Value| clorus_interop::RawValue(v as *mut std::ffi::c_void);
        let result = unsafe {
            match args.len() {
                1 => {
                    let f: libloading::Symbol<unsafe extern "C" fn(clorus_interop::RawValue) -> clorus_interop::RawValue> =
                        library.get(call.symbol.as_bytes()).unwrap();
                    f(raw(args[0]))
                }
                2 => {
                    type Two = unsafe extern "C" fn(clorus_interop::RawValue, clorus_interop::RawValue) -> clorus_interop::RawValue;
                    let f: libloading::Symbol<Two> = library.get(call.symbol.as_bytes()).unwrap();
                    f(raw(args[0]), raw(args[1]))
                }
                n => panic!("{n} arguments"),
            }
        };
        for arg in args {
            clorus_runtime::value::clorus_release(arg);
        }
        let result = result.0 as *mut clorus_runtime::value::Value;
        if unsafe { clorus_runtime::value::tag_of(result) } == clorus_runtime::value::ValueTag::Exception {
            return format!("raised {}", printed(result));
        }
        printed(result)
    }

    const SHAPES: &str = r#"
#[derive(Debug, PartialEq)]
pub struct Square(pub i64);
impl std::fmt::Display for Square {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "square {}", self.0) }
}
pub fn square(side: i64) -> Square { Square(side) }
pub fn area(s: &Square) -> i64 { s.0 * s.0 }
pub fn parse(text: &str) -> Result<Square, std::num::ParseIntError> { text.parse().map(Square) }
pub fn find(xs: Vec<i64>, x: i64) -> Option<Square> { xs.contains(&x).then(|| Square(x)) }
pub fn shout<S: AsRef<str>>(s: S) -> String { s.as_ref().to_uppercase() }
pub fn twice<N: Into<f64>>(n: N) -> f64 { n.into() * 2.0 }
"#;

    /// The project's crates are one Rust `dylib`, which each bridge library
    /// the JIT loads links, so each crate is in a process once; an
    /// executable's static library holds them itself.
    #[test]
    fn the_projects_crates_are_one_library_each_bridge_links() {
        let mut dependencies = BTreeMap::new();
        dependencies.insert("gpui-platform".to_string(), RustDependency::from_spec(toml::Value::String("0.1".to_string())).unwrap());
        let spec = BridgeSpec { dependencies, adapters: BTreeMap::new(), registrations: Vec::new() };
        let toml = cargo_toml(&spec, Uses::default()).unwrap();
        assert!(toml.contains("crate-type = [\"dylib\"]") && toml.contains("shared = [\"dep:clorus_deps\"]"), "{toml}");
        assert!(toml.contains("[dependencies.clorus_deps]\noptional = true\npath = \"deps\""), "{toml}");
        let deps = deps_cargo_toml(&spec, Uses::default()).unwrap();
        assert!(deps.contains("name = \"clorus_deps\"") && deps.contains("crate-type = [\"dylib\"]") && deps.contains("gpui-platform"), "{deps}");
        assert_eq!(deps_lib_rs(&spec), "// Generated by clorus: the project's Rust crates, one copy per process.\npub extern crate gpui_platform;\npub extern crate clorus_interop;\n");
        let (lib, _) = lib_rs(&spec, Uses::default());
        assert!(lib.contains("#[cfg(feature = \"shared\")]\nextern crate clorus_deps;") && lib.contains("static CLORUS_LOADED_AT"), "{lib}");
        // The adapters find libstd and the dependency library, as the JIT
        // builds them; the dependency library is linked by its own name.
        let paths = [PathBuf::from("/std"), PathBuf::from("/deps")];
        let adapters = build_rs(&Linking { when: Some("shared"), run_paths: &paths, install_name: None, lenient: false });
        assert!(adapters.contains("if std::env::var_os(\"CARGO_FEATURE_SHARED\").is_some()"), "{adapters}");
        assert!(adapters.contains("-Wl,-rpath,/std") && adapters.contains("-Wl,-rpath,/deps"), "{adapters}");
        assert!(!adapters.contains("dynamic_lookup"), "the adapters are linked strictly: {adapters}");
        let library = build_rs(&Linking { when: None, run_paths: &paths[..1], install_name: Some("libclorus_deps_k.dylib"), lenient: true });
        if cfg!(target_os = "macos") {
            assert!(library.contains("-Wl,-install_name,@rpath/libclorus_deps_k.dylib"), "{library}");
            assert!(library.contains("-Wl,-undefined,dynamic_lookup"), "{library}");
        }
        assert_ne!(kept_deps(Path::new("/b"), "k1"), kept_deps(Path::new("/b"), "k2"));
    }

    #[test]
    fn async_calls_run_on_tokio_when_a_crate_depends_on_it() {
        let lock = |deps: &str| {
            format!(
                "version = 3\n\n[[package]]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\ndependencies = [\"clorus-interop\", \"web\"]\n\n\
                 [[package]]\nname = \"clorus-interop\"\nversion = \"0.1.0\"\ndependencies = [\"tokio\"]\n\n\
                 [[package]]\nname = \"web\"\nversion = \"0.1.0\"\ndependencies = [{deps}]\n\n\
                 [[package]]\nname = \"tokio\"\nversion = \"1.54.2\"\n"
            )
        };
        assert!(depends_on(&lock("\"tokio\""), "tokio"));
        assert!(depends_on(&lock("\"tokio 1.54.2\""), "tokio"));
        assert_eq!(Uses::of(&lock("\"futures-core 0.3.31\"")), Uses { streams: true, ..Uses::default() });
        assert_eq!(Uses::of(&lock("\"serde 1.0.230\"")), Uses { serde: true, ..Uses::default() });
        // Not a crate of the same prefix; not the interop crate's own.
        assert!(!depends_on(&lock("\"tokio-util\""), "tokio"));
        let interop = "version = 3\n\n[[package]]\nname = \"clorus-interop\"\nversion = \"0.1.0\"\ndependencies = [\"tokio\"]\n";
        assert!(!depends_on(interop, "tokio"));
        // The project's own dependency on it is one, as the bridge's lists it.
        let direct = format!("version = 3\n\n[[package]]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\ndependencies = [\"clorus-interop\", \"tokio\"]\n");
        assert!(depends_on(&direct, "tokio"));
        assert!(!depends_on("not a lock", "tokio"));
        let spec = BridgeSpec { dependencies: BTreeMap::new(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let tokio = Uses { tokio: true, ..Uses::default() };
        let (with, _) = lib_rs(&spec, tokio);
        assert!(with.contains("clorus_interop::run_on_tokio();"), "{with}");
        assert!(!lib_rs(&spec, Uses::default()).0.contains("tokio"));
        // One runtime per process: the interop crate's, which the
        // dependency library holds once.
        for toml in [cargo_toml(&spec, tokio).unwrap(), deps_cargo_toml(&spec, tokio).unwrap()] {
            assert!(toml.contains("features = [\"tokio\"]"), "{toml}");
        }
        assert!(!cargo_toml(&spec, Uses::default()).unwrap().contains("tokio"));
        let streams = cargo_toml(&spec, Uses { streams: true, ..Uses::default() }).unwrap();
        assert!(streams.contains("features = [\"streams\"]"), "{streams}");
        let all = cargo_toml(&spec, Uses { streams: true, serde: true, tokio: true }).unwrap();
        assert!(all.contains("features = [\"streams\", \"serde\", \"tokio\"]"), "{all}");
        assert!(needs_network("error: no matching package named `tokio` found\nnote: offline mode (via `--offline`)"));
        assert!(!needs_network("error[E0308]: mismatched types"));
    }

    #[test]
    fn with_serde_values_pass_as_their_data_and_values_return_as_data() {
        // A generic argument takes any value as its data, after every
        // other way; a struct's, read from the data; each combination is
        // tried again with the call's value settled as data.
        let plain = combinations(&[1], &Passing::default());
        let data = combinations(&[1], &Passing { data: true, ..Passing::default() });
        assert!(plain.iter().all(|(_, t)| !uses_data(&[t.clone()])));
        assert_eq!(data.len(), (plain.len() + AS_DATA.len()) * 2);
        let ways: Vec<&Vec<String>> = data.iter().map(|(_, t)| t).collect();
        assert_eq!(ways[plain.len()], &vec![AS_DATA[0].to_string()]);
        assert!(ways.iter().any(|t| t == &&vec![AS_DATA[1].to_string(), SETTLED.to_string()]));
        let copied = combinations(&[1], &Passing { copied: BTreeSet::from([1]), data: true, ..Passing::default() });
        let copied: Vec<Vec<String>> = copied.into_iter().map(|(_, t)| t).collect();
        assert_eq!(copied[..3], [vec![BY_COPY.to_string()], vec![READ.to_string()], vec![BY_TAKING.to_string()]]);
        assert_eq!(arguments("gpui::App.open_window", 1, &[1], &[BY_TAKING])[0], "clorus_interop::taken(&clorus_interop::Arg::new(a1, 1, \"gpui::App.open_window\"))?");
        assert_eq!(arguments("people::greet", 1, &[1], &[READ])[0], "clorus_interop::data::read(&clorus_interop::Arg::new(a1, 1, \"people::greet\"))?");
        // A settled call is wrapped, an unsettled one is not; nor are any
        // types beyond the arguments' named types.
        let call = clorus::RustCall::function("serde_json::from_str", 1);
        assert_eq!(call_expression::<&str>(&call, &[], &[SETTLED]), "clorus_interop::returned!(clorus_interop::data::settled(serde_json::from_str(clorus_interop::arg_at(&clorus_interop::Arg::new(a1, 1, \"serde_json::from_str\"))?)))");
        assert!(!call_expression::<&str>(&call, &[], &[]).contains("settled"));
        assert!(named_among(&[vec![READ.to_string(), SETTLED.to_string()], vec![AS_DATA[1].to_string()]]).is_empty());
        // With no argument to tell apart, the one way is the body.
        let arm = Arm { kinds: Vec::new(), types: vec![SETTLED.into()], expression: "call()".into() };
        assert_eq!(dispatching_body("f", &[], &[arm]), "call()");
    }

    #[test]
    fn a_host_builds_the_calls_a_program_makes_and_settles_generic_ones() {
        in_own_process("a_host_builds_the_calls_a_program_makes_and_settles_generic_ones", || {
            let dir = tempfile::tempdir().unwrap();
            let geometry = path_crate(&dir.path().join("geometry"), SHAPES);
            let dependencies: BTreeMap<String, RustDependency> = [("geometry".to_string(), geometry)].into_iter().collect();
            let target = dir.path().join("target");
            let mut host = BridgeHost::new(dependencies.clone(), target.clone(), false);

            let calls: Vec<clorus::RustCall> = [("square", 1), ("area", 1), ("parse", 1), ("find", 2), ("shout", 1), ("twice", 1)]
                .iter()
                .map(|(name, arity)| clorus::RustCall::function(&format!("geometry::{name}"), *arity))
                .collect();
            host.add(&calls).expect("the calls build");
            let by = |name: &str| calls.iter().find(|c| c.path == format!("geometry::{name}")).unwrap();
            let long = clorus_runtime::value::Value::long;
            let string = clorus_runtime::value::Value::string;

            // A Rust value with no Clojure meaning is a handle: printed as an
            // object, its Display as its text; passed back by reference.
            let square = |side| {
                let bridge = host.built().unwrap();
                let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
                let f: libloading::Symbol<unsafe extern "C" fn(clorus_interop::RawValue) -> clorus_interop::RawValue> =
                    unsafe { library.get(by("square").symbol.as_bytes()) }.unwrap();
                let side = long(side);
                let result = unsafe { f(clorus_interop::RawValue(side as *mut std::ffi::c_void)) }.0 as *mut clorus_runtime::value::Value;
                clorus_runtime::value::clorus_release(side);
                result
            };
            assert!(call_through(&host, by("square"), vec![long(3)]).contains("\"square 3\""));
            assert_eq!(call_through(&host, by("area"), vec![square(4)]), "16");
            // Ok's value and Some's are returned as any value is; Err raises,
            // None is nil.
            assert!(call_through(&host, by("parse"), vec![string("7")]).contains("\"square 7\""));
            let raised = call_through(&host, by("parse"), vec![string("x")]);
            assert!(raised.starts_with("raised") && raised.contains("invalid digit found in string"), "{raised}");
            let vector = |items: &[i64]| {
                let items: Vec<_> = items.iter().map(|n| long(*n)).collect();
                let vector = clorus_runtime::collections::clorus_vector_of(items.as_ptr(), items.len() as u32);
                items.into_iter().for_each(|v| clorus_runtime::value::clorus_release(v));
                vector
            };
            assert!(call_through(&host, by("find"), vec![vector(&[1, 2]), long(2)]).contains("square 2"));
            assert_eq!(call_through(&host, by("find"), vec![vector(&[1, 2]), long(5)]), "nil");
            // Generic: a value is passed as the first type its kind can be
            // that the function accepts.
            assert_eq!(call_through(&host, by("shout"), vec![string("hi")]), "\"HI\"");
            let raised = call_through(&host, by("shout"), vec![long(1)]);
            assert!(raised.starts_with("raised") && raised.contains("geometry::shout: argument 1 must be a string"), "{raised}");
            assert_eq!(call_through(&host, by("twice"), vec![long(4)]), "8.0");
            assert_eq!(call_through(&host, by("twice"), vec![clorus_runtime::value::Value::double(1.5)]), "3.0");
            let raised = call_through(&host, by("area"), vec![long(4)]);
            assert!(raised.starts_with("raised") && raised.contains("geometry::area: argument 1: expected a geometry::Square"), "{raised}");

            // The next run starts with these calls, settled, and finds them
            // built: Cargo does not run.
            let mut next = BridgeHost::new(dependencies, target, false);
            next.add(&[]).unwrap();
            assert!(!next.built().unwrap().built, "the same calls: Cargo is not run");
            assert_eq!(call_through(&next, by("shout"), vec![string("again")]), "\"AGAIN\"");
        });
    }

    #[test]
    fn a_call_rust_rejects_names_the_call_and_says_why() {
        in_own_process("a_call_rust_rejects_names_the_call_and_says_why", || {
            let dir = tempfile::tempdir().unwrap();
            let geometry = path_crate(&dir.path().join("geometry"), SHAPES);
            let mut host = BridgeHost::new([("geometry".to_string(), geometry)].into_iter().collect(), dir.path().join("target"), false);
            let said = |errors: Vec<clorus::RustCallError>| errors.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n");
            let error = said(host.add(&[clorus::RustCall::function("geometry::volume", 1)]).unwrap_err());
            assert!(error.starts_with("geometry::volume cannot be called with 1 argument: cannot find function `volume`"), "{error}");
            let error = said(host.add(&[clorus::RustCall::function("geometry::area", 2)]).unwrap_err());
            assert!(error.contains("geometry::area cannot be called with 2 arguments"), "{error}");
            assert!(error.contains("takes 1 argument"), "{error}");
            // A rejected call is forgotten: the rest still build.
            host.add(&[clorus::RustCall::function("geometry::square", 1)]).expect("builds");
        });
    }

    #[test]
    fn a_call_into_a_crate_the_project_does_not_depend_on_says_to_add_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = BridgeHost::new(BTreeMap::new(), dir.path().join("target"), false);
        let errors = host.add(&[clorus::RustCall::function("serde_json::to_string", 1)]).unwrap_err();
        assert_eq!(
            errors[0].message,
            "serde_json::to_string cannot be called: `serde_json` is not a Rust dependency of this project; add it with `clorus add serde_json`"
        );
        // Nothing was built for it, and the standard library needs no dependency.
        assert!(!bridge_dir(&dir.path().join("target")).exists());
        assert!(crate_of(&clorus::RustCall::function("std::env::var", 1)).is_none());
    }

    #[test]
    fn a_type_rustc_could_not_infer_is_told_from_one_it_named() {
        assert_eq!(unsatisfied_type("the trait bound `Point: FromArg<'_>` is not satisfied"), Some("Point"));
        assert_eq!(unsatisfied_type("the trait bound `Result<_, _>: FromArg<'_>` is not satisfied"), Some("Result<_, _>"));
        assert_eq!(unsatisfied_type("the trait bound `HashMap<K, V>: Foo` is not satisfied"), Some("HashMap<K, V>"));
        assert!(uninferred("Result<_, _>") && uninferred("_") && uninferred("!"));
        assert!(!uninferred("my_crate::Point_3d") && !uninferred("Point"));
        assert!(!uninferred("Context<'_, Point>") && uninferred("Context<'_, _>"));
    }

    #[test]
    fn a_missing_toolchain_says_what_to_install() {
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        let said = cannot_run("cargo", &missing);
        assert!(said.contains("calling Rust needs Cargo and rustc") && said.contains("https://rustup.rs"), "{said}");
        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(cannot_run("rustc", &other).starts_with("cannot run rustc: "));
    }

    #[test]
    fn an_adapter_rustc_rejects_is_reported_with_rustcs_error() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("bad".into(), "#[no_mangle] pub extern \"C\" fn bad() { geometry::volume(); }".into());
        let error = build(&spec, &dir.path().join("target"), false).unwrap_err();
        let said = &error.adapters["bad"].said;
        assert!(said.contains("volume"), "{error:?}");
        assert!(!said.contains("#[no_mangle]"), "the generated code is not shown: {said}");
    }
}
