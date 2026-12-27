//! Namespaces at run time, as Clojure's `clojure.lang.Namespace`.
//!
//! Every namespace a program defines a var in, or names, is in one registry:
//! its interned vars by name, its aliases and the vars it refers. A `def`
//! interns its var here (`clorus_define_var` calls `intern`), and an `ns` or
//! `require` form records its aliases and refers when it runs, so `resolve`,
//! `ns-publics`, `find-var` and the rest see what the program defined.
//! Resolution of an unqualified symbol falls back to `clojure.core`, which
//! every namespace refers, as Clojure's do.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::value::{Value, ValueTag};

/// The namespace every namespace refers.
const CORE: &str = "clojure.core";

/// A namespace: its name and what it maps symbols to.
pub struct Namespace {
    pub name: String,
    mappings: Mutex<Mappings>,
}

#[derive(Default)]
struct Mappings {
    /// The vars interned in the namespace, by name. Each is retained.
    interns: BTreeMap<String, *mut Value>,
    /// Alias -> the namespace it names.
    aliases: BTreeMap<String, String>,
    /// A referred name -> the qualified name of the var it refers to.
    refers: BTreeMap<String, String>,
    /// `clojure.core`'s public vars are referred by name unless
    /// `refer-clojure` chose which (then `refers` has them), as Clojure's
    /// `ns` refers them.
    chose_core: bool,
    /// Names of core's no longer referred here (`ns-unmap`).
    unmapped: BTreeSet<String>,
    /// The namespace's metadata, a map (retained), or None for none:
    /// what its `ns` form's docstring and attr map give, or `reset-meta!`.
    metadata: Option<*mut Value>,
}

// A namespace no longer registered (`remove-ns`) and no longer a value
// anywhere releases what it retained: its vars and its metadata.
impl Drop for Mappings {
    fn drop(&mut self) {
        for owned in std::mem::take(&mut self.interns).into_values().chain(self.metadata.take()) {
            unsafe { crate::value::clorus_release(owned) };
        }
    }
}

impl Mappings {
    /// Whether `name` resolves to core's var of that name when nothing
    /// here maps it.
    fn refers_core(&self, name: &str) -> bool {
        !self.chose_core && !self.unmapped.contains(name)
    }
}

// The var values a namespace holds are shared, refcounted values; the
// mappings are behind a mutex.
unsafe impl Send for Namespace {}
unsafe impl Sync for Namespace {}

impl Namespace {
    fn mappings(&self) -> std::sync::MutexGuard<'_, Mappings> {
        self.mappings.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The namespace's metadata, owned: a map, or nil.
    pub(crate) fn meta(&self) -> *mut Value {
        match self.mappings().metadata {
            Some(map) => {
                unsafe { crate::value::clorus_retain(map) };
                map
            }
            None => Value::nil(),
        }
    }

    /// `(reset-meta! ns map)`: `map` (borrowed; nil for none) is the
    /// namespace's metadata from now on.
    pub(crate) fn reset_meta(&self, map: *mut Value) {
        let map = (!map.is_null() && unsafe { crate::value::tag_of(map) } == ValueTag::HashMap).then(|| {
            unsafe { crate::value::clorus_retain(map) };
            map
        });
        let old = std::mem::replace(&mut self.mappings().metadata, map);
        if let Some(old) = old {
            unsafe { crate::value::clorus_release(old) };
        }
    }

    /// The var interned as `name`, borrowed.
    fn interned(&self, name: &str) -> Option<*mut Value> {
        self.mappings().interns.get(name).copied()
    }

    /// The var `symbol` names in this namespace, borrowed: as Clojure's
    /// `ns-resolve`. A qualified symbol's namespace part is an alias or a
    /// namespace's name; an unqualified one is interned here, referred, or
    /// in `clojure.core`.
    fn resolve(&self, symbol: &str) -> Option<*mut Value> {
        match split(symbol) {
            (Some(ns), name) => {
                let target = self.mappings().aliases.get(ns).cloned().unwrap_or_else(|| ns.to_string());
                find(&target)?.interned(name)
            }
            (None, name) => {
                if let Some(var) = self.interned(name) {
                    return Some(var);
                }
                let (referred, refers_core) = {
                    let mappings = self.mappings();
                    (mappings.refers.get(name).cloned(), mappings.refers_core(name))
                };
                match referred {
                    Some(qualified) => find_var(&qualified),
                    None if self.name != CORE && refers_core => find(CORE)?.interned(name),
                    None => None,
                }
            }
        }
    }
}

impl Namespace {
    /// The qualified name of the var of another namespace that `name`
    /// refers to here, which interning a var of its own as `name` replaces;
    /// None when it names one of this namespace's or nothing.
    fn replaced_by_intern(&self, name: &str) -> Option<String> {
        let (referred, refers_core) = {
            let mappings = self.mappings();
            if mappings.interns.contains_key(name) {
                return None;
            }
            (mappings.refers.get(name).cloned(), mappings.refers_core(name))
        };
        match referred {
            Some(qualified) => Some(qualified),
            None if self.name != CORE && refers_core => find(CORE)?.interned(name).map(|_| format!("{CORE}/{name}")),
            None => None,
        }
    }

    /// Its aliases: (alias, the namespace it names).
    pub fn aliases(&self) -> Vec<(String, String)> {
        self.mappings().aliases.iter().map(|(a, n)| (a.clone(), n.clone())).collect()
    }

    /// The names it refers from other namespaces: (name, the namespace of
    /// the var it refers to, the var's name there).
    pub fn refers(&self) -> Vec<(String, String, String)> {
        self.mappings()
            .refers
            .iter()
            .filter_map(|(name, qualified)| {
                let (ns, var) = qualified.split_once('/')?;
                Some((name.clone(), ns.to_string(), var.to_string()))
            })
            .collect()
    }
}

/// The namespace `*ns*` is: this thread's binding of it, else its root;
/// `user` before core defines `*ns*`.
pub fn current() -> Arc<Namespace> {
    let name = find_var("clojure.core/*ns*").and_then(|var| unsafe {
        let value = crate::var::clorus_var_get((*var).as_var());
        let name = namespace_of(value).map(|ns| ns.name.clone());
        if !value.is_null() {
            crate::value::clorus_release(value);
        }
        name
    });
    find_or_create(name.as_deref().unwrap_or("user"))
}

/// How the reader resolves names while the program runs: `::k` and
/// `alias/x` through the namespace's aliases, and the symbols syntax-quote
/// qualifies through the vars it can see, as Clojure's reader does with
/// `*ns*`.
pub struct ReadingIn(pub Arc<Namespace>);

impl clorus_syntax::reader::Resolve for ReadingIn {
    fn namespace(&self) -> String {
        self.0.name.clone()
    }
    fn alias(&self, alias: &str) -> Option<String> {
        self.0.mappings().aliases.get(alias).cloned()
    }
    fn resolve(&self, symbol: &str) -> Option<String> {
        self.0.resolve(symbol).map(|var| unsafe { (*(*var).as_var()).name.clone() })
    }
}

/// `ns/name` as (Some(ns), name); `name` (or `/`) as (None, name).
fn split(symbol: &str) -> (Option<&str>, &str) {
    match symbol.find('/') {
        Some(i) if symbol != "/" => (Some(&symbol[..i]), &symbol[i + 1..]),
        _ => (None, symbol),
    }
}

fn registry() -> &'static Mutex<BTreeMap<String, Arc<Namespace>>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<String, Arc<Namespace>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// The namespace named `name`, if there is one.
pub fn find(name: &str) -> Option<Arc<Namespace>> {
    registry().lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
}

/// The namespace named `name`, made if there is none.
pub fn find_or_create(name: &str) -> Arc<Namespace> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(name.to_string())
        .or_insert_with(|| Arc::new(Namespace { name: name.to_string(), mappings: Default::default() }))
        .clone()
}

/// The var a qualified name (`ns/name`) names, borrowed.
pub(crate) fn find_var(qualified: &str) -> Option<*mut Value> {
    match split(qualified) {
        (Some(ns), name) => find(ns)?.interned(name),
        (None, _) => None,
    }
}

/// Intern `var` (a Var value) under its qualified name. A var already
/// interned there is the same var, as `def` keeps it; another one replaces it.
pub(crate) fn intern(qualified: &str, var: *mut Value) {
    let (Some(ns), name) = split(qualified) else {
        return;
    };
    let namespace = find_or_create(ns);
    // A name that referred another namespace's var -- one it was told to
    // refer, or core's -- is this namespace's own from now on, with the
    // warning Clojure gives. Found before the mappings are held: core's
    // are another lock.
    if let Some(replaced) = namespace.replaced_by_intern(name) {
        eprintln!("warning: {name} referred to #'{replaced} in namespace {ns}; it is #'{ns}/{name} from now on");
    }
    let mut mappings = namespace.mappings();
    if mappings.interns.get(name) == Some(&var) {
        return;
    }
    // Its own var replaces what the name referred, as Clojure's intern
    // replaces the mapping.
    mappings.refers.remove(name);
    unsafe { crate::value::clorus_retain(var) };
    if let Some(old) = mappings.interns.insert(name.to_string(), var) {
        unsafe { crate::value::clorus_release(old) };
    }
}

/// A new reference to `namespace` as a value.
fn namespace_value(namespace: Arc<Namespace>) -> *mut Value {
    Value::from_ptr(ValueTag::Namespace, Arc::into_raw(namespace) as *mut u8)
}

/// Free a Namespace value's reference to its namespace.
pub(crate) unsafe fn release_namespace_value(val: *mut Value) {
    drop(unsafe { Arc::from_raw((*val).as_ptr() as *const Namespace) });
}

/// The namespace a Namespace value is, borrowed.
pub(crate) unsafe fn namespace_of<'a>(val: *mut Value) -> Option<&'a Namespace> {
    (!val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Namespace).then(|| unsafe { &*((*val).as_ptr() as *const Namespace) })
}

/// The text of a symbol or string value.
unsafe fn name_of<'a>(val: *mut Value) -> Option<&'a str> {
    if val.is_null() {
        return None;
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Symbol => Some(unsafe { (*val).as_symbol() }),
        ValueTag::String => Some(unsafe { (*val).as_string() }),
        _ => None,
    }
}

/// A var for Clorus code: a new reference, or nil.
fn var_or_nil(var: Option<*mut Value>) -> *mut Value {
    match var {
        Some(var) => {
            unsafe { crate::value::clorus_retain(var) };
            var
        }
        None => Value::nil(),
    }
}

/// A map from symbols to values (each retained by the map).
unsafe fn symbol_map(entries: impl Iterator<Item = (String, *mut Value)>) -> *mut Value {
    let mut map = crate::map::clorus_map_empty();
    for (name, val) in entries {
        let key = Value::symbol(&name);
        let next = unsafe { crate::map::clorus_map_assoc(map, key, val) };
        for owned in [map, key] {
            unsafe { crate::value::clorus_release(owned) };
        }
        map = next;
    }
    map
}

// ========================================
// FFI exports, for clojure.core
// ========================================

/// `(find-ns sym)`: the namespace named `sym`, or nil. Borrows `name`.
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_find_ns(name: *mut Value) -> *mut Value {
    unsafe { name_of(name).and_then(find).map_or_else(Value::nil, namespace_value) }
}

/// `(create-ns sym)`: the namespace named `sym`, made if there is none.
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_create_ns(name: *mut Value) -> *mut Value {
    unsafe { name_of(name).map(find_or_create).map_or_else(Value::nil, namespace_value) }
}

/// `(all-ns)`: every namespace, as a vector (core makes it a seq).
#[no_mangle]
pub extern "C" fn clorus_all_ns() -> *mut Value {
    let all: Vec<Arc<Namespace>> = registry().lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
    let mut vector = crate::vector::clorus_vector_empty();
    for namespace in all {
        let ns = namespace_value(namespace);
        let next = unsafe { crate::collections::clorus_conj(vector, ns) };
        for owned in [vector, ns] {
            unsafe { crate::value::clorus_release(owned) };
        }
        vector = next;
    }
    vector
}

/// What an `ns` form with a docstring or attr map does: the metadata of
/// the namespace `name` (made if there is none) is `map` from now on, as
/// Clojure's `ns` resets it. Returns nil; borrows both.
///
/// # Safety
///
/// `name` and `map` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_reset_meta(name: *mut Value, map: *mut Value) -> *mut Value {
    if let Some(name) = unsafe { name_of(name) } {
        find_or_create(name).reset_meta(map);
    }
    Value::nil()
}

/// `(ns-name ns)`: the namespace's name, a symbol.
///
/// # Safety
///
/// `ns` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_name(ns: *mut Value) -> *mut Value {
    unsafe { namespace_of(ns).map_or_else(Value::nil, |ns| Value::symbol(&ns.name)) }
}

/// What `clorus_ns_map` lists of a namespace.
#[repr(i64)]
enum Listing {
    /// `ns-interns`: every var interned in it.
    Interns = 0,
    /// `ns-publics`: its interned vars that are not private.
    Publics = 1,
    /// `ns-refers`: the vars it refers.
    Refers = 2,
    /// `ns-aliases`: its aliases, to their namespaces.
    Aliases = 3,
}

/// A map of what `which` (a `Listing`) lists of `ns`: symbol -> var, or
/// symbol -> namespace for aliases.
///
/// # Safety
///
/// `ns` and `which` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_map(ns: *mut Value, which: *mut Value) -> *mut Value {
    let Some(namespace) = (unsafe { namespace_of(ns) }) else {
        return Value::nil();
    };
    let which = if !which.is_null() && unsafe { crate::value::tag_of(which) } == ValueTag::Long { unsafe { crate::value::long_of(which) } } else { -1 };
    let mappings = namespace.mappings();
    let entries: Vec<(String, *mut Value)> = if which == Listing::Interns as i64 || which == Listing::Publics as i64 {
        mappings
            .interns
            .iter()
            .filter(|(_, var)| which == Listing::Interns as i64 || !unsafe { is_private(**var) })
            .map(|(name, var)| (name.clone(), *var))
            .collect()
    } else if which == Listing::Refers as i64 {
        // Every namespace but core refers core's public vars, as
        // Clojure's `ns` does; its own refers come after, replacing them.
        let refers = mappings.refers.clone();
        let core_names = |name: &String| mappings.refers_core(name);
        let core: Vec<(String, *mut Value)> = match find(CORE).filter(|_| namespace.name != CORE) {
            Some(core) => core
                .mappings()
                .interns
                .iter()
                .filter(|(name, var)| core_names(name) && !unsafe { is_private(**var) })
                .map(|(n, v)| (n.clone(), *v))
                .collect(),
            None => Vec::new(),
        };
        drop(mappings);
        let own = refers.into_iter().filter_map(|(name, qualified)| Some((name, find_var(&qualified)?)));
        core.into_iter().chain(own).collect()
    } else if which == Listing::Aliases as i64 {
        let aliases = mappings.aliases.clone();
        drop(mappings);
        let map = unsafe { symbol_map(aliases.into_iter().filter_map(|(alias, target)| {
            let ns = namespace_value(find(&target)?);
            Some((alias, ns))
        })) };
        return map;
    } else {
        Vec::new()
    };
    unsafe { symbol_map(entries.into_iter()) }
}

/// The class value a class name gives: a host class by its simple name
/// (`File`), a record or type by its qualified one, as Clorus's `class`.
fn class_value(qualified: &str) -> *mut Value {
    match clorus_syntax::classes::find(qualified) {
        Some(class) => Value::symbol(class.name),
        None => Value::symbol(qualified),
    }
}

/// `(import ...)`: import each class named in `names` (a vector of
/// qualified names, which the compiler has checked) into `*ns*`, as
/// Clojure's import does when it runs. Returns the last one's class.
///
/// # Safety
///
/// `names` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_import(names: *mut Value) -> *mut Value {
    let namespace = current();
    let names = unsafe { crate::protocols::items_of(names) };
    let imported = (|| {
        let mut last = None;
        for &name in &names {
            let qualified = unsafe { crate::host::string_arg(name) }.ok_or_else(|| crate::protocols::cast_error(name, "String"))?;
            clorus_syntax::classes::import(&namespace.name, qualified)
                .map_err(|message| crate::error::raise(crate::error::Kind::IllegalArgument, &message))?;
            last = Some(qualified.to_string());
        }
        Ok(last)
    })();
    for name in names {
        unsafe { crate::value::clorus_release(name) };
    }
    match imported {
        Ok(last) => last.map_or_else(Value::nil, |qualified| class_value(&qualified)),
        Err(error) => error,
    }
}

/// `(ns-imports ns)`: the classes `ns` imports, symbol -> class: every
/// `java.lang` class, as Clojure imports them into every namespace, and
/// those it imports.
///
/// # Safety
///
/// `ns` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_imports(ns: *mut Value) -> *mut Value {
    let namespace = match unsafe { namespace_arg(ns) } {
        Ok(namespace) => namespace,
        Err(error) => return error,
    };
    let lang = clorus_syntax::classes::CLASSES
        .iter()
        .filter(|class| class.package == "java.lang")
        .map(|class| (class.name.to_string(), Value::symbol(class.name)));
    let own = clorus_syntax::classes::imports(&namespace.name)
        .into_iter()
        .map(|(simple, qualified)| (simple, class_value(&qualified)));
    let entries: Vec<(String, *mut Value)> = lang.chain(own).collect();
    let map = unsafe { symbol_map(entries.iter().cloned()) };
    for (_, value) in entries {
        unsafe { crate::value::clorus_release(value) };
    }
    map
}

/// Whether a Var value's metadata marks it private.
unsafe fn is_private(var: *mut Value) -> bool {
    let var = unsafe { &*(*var).as_var() };
    var.get_meta("private").is_some_and(|v| unsafe { crate::value::clorus_is_truthy(v) } != 0)
}

/// `(ns-resolve ns sym)`: the var `sym` names in `ns`, or nil.
///
/// # Safety
///
/// `ns` and `symbol` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_resolve(ns: *mut Value, symbol: *mut Value) -> *mut Value {
    unsafe {
        let var = namespace_of(ns).zip(name_of(symbol)).and_then(|(ns, symbol)| ns.resolve(symbol));
        var_or_nil(var)
    }
}

/// `(find-var 'ns/name)`: the var, or nil.
///
/// # Safety
///
/// `symbol` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_find_var(symbol: *mut Value) -> *mut Value {
    unsafe { var_or_nil(name_of(symbol).and_then(find_var)) }
}

/// Make `name` (a string) the namespace code is in: the root of `*ns*`,
/// once `clojure.core/*ns*` is defined. Returns the namespace.
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_ns(name: *mut Value) -> *mut Value {
    unsafe {
        let Some(name) = name_of(name) else {
            return Value::nil();
        };
        let namespace = namespace_value(find_or_create(name));
        if let Some(var) = find_var("clojure.core/*ns*") {
            (*(*var).as_var()).set_root(namespace);
        }
        namespace
    }
}

/// Make `file` (a string) what `*file*` names: the root of
/// `clojure.core/*file*`, once it is defined, as the loader sets it while
/// a file loads. Returns nil.
///
/// # Safety
///
/// `file` is a live value (`file` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_set_file(file: *mut Value) -> *mut Value {
    unsafe {
        if !file.is_null() && crate::value::tag_of(file) == ValueTag::String {
            if let Some(var) = find_var("clojure.core/*file*") {
                (*(*var).as_var()).set_root(file);
            }
        }
        Value::nil()
    }
}

/// Record that namespace `ns` (a name) aliases `alias` to `target`.
///
/// # Safety
///
/// `ns`, `alias` and `target` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_add_alias(ns: *mut Value, alias: *mut Value, target: *mut Value) -> *mut Value {
    unsafe {
        if let (Some(ns), Some(alias), Some(target)) = (name_of(ns), name_of(alias), name_of(target)) {
            find_or_create(ns).mappings().aliases.insert(alias.to_string(), target.to_string());
        }
        Value::nil()
    }
}

/// Record that namespace `ns` (a name) refers `name` to the var `qualified`.
///
/// # Safety
///
/// `ns`, `name` and `qualified` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_add_refer(ns: *mut Value, name: *mut Value, qualified: *mut Value) -> *mut Value {
    unsafe {
        if let (Some(ns), Some(name), Some(qualified)) = (name_of(ns), name_of(name), name_of(qualified)) {
            find_or_create(ns).mappings().refers.insert(name.to_string(), qualified.to_string());
        }
        Value::nil()
    }
}

/// Record that namespace `ns` refers every public var of `from` (names), as
/// `:refer :all` does: the vars it has now.
///
/// # Safety
///
/// `ns` and `from` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_refer_all(ns: *mut Value, from: *mut Value) -> *mut Value {
    let (Some(ns), Some(from)) = (unsafe { name_of(ns) }, unsafe { name_of(from) }) else {
        return Value::nil();
    };
    let Some(source) = find(from) else {
        return Value::nil();
    };
    let names: Vec<String> = source
        .mappings()
        .interns
        .iter()
        .filter(|(_, var)| !unsafe { is_private(**var) })
        .map(|(name, _)| name.clone())
        .collect();
    let target = find_or_create(ns);
    let mut mappings = target.mappings();
    for name in names {
        mappings.refers.insert(name.clone(), format!("{from}/{name}"));
    }
    Value::nil()
}

/// The symbol `sym` (borrowed) names, or the cast error to raise.
unsafe fn symbol_arg<'a>(sym: *mut Value) -> Result<&'a str, *mut Value> {
    if sym.is_null() || unsafe { crate::value::tag_of(sym) } != ValueTag::Symbol {
        return Err(crate::protocols::cast_error(sym, "clojure.lang.Symbol"));
    }
    Ok(unsafe { (*sym).as_symbol() })
}

/// The namespace `ns` (a namespace value, borrowed) is, or the cast error.
unsafe fn namespace_arg<'a>(ns: *mut Value) -> Result<&'a Namespace, *mut Value> {
    (unsafe { namespace_of(ns) }).ok_or_else(|| crate::protocols::cast_error(ns, "clojure.lang.Namespace"))
}

/// `(ns-unmap ns sym)`: `ns` no longer maps `sym`: not to a var interned
/// there, one it refers, or core's. Returns nil.
///
/// # Safety
///
/// `ns` and `sym` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_unmap(ns: *mut Value, sym: *mut Value) -> *mut Value {
    let namespace = match unsafe { namespace_arg(ns) } {
        Ok(namespace) => namespace,
        Err(error) => return error,
    };
    let name = match unsafe { symbol_arg(sym) } {
        Ok(name) => name,
        Err(error) => return error,
    };
    let removed = {
        let mut mappings = namespace.mappings();
        mappings.refers.remove(name);
        mappings.unmapped.insert(name.to_string());
        mappings.interns.remove(name)
    };
    if let Some(var) = removed {
        unsafe { crate::value::clorus_release(var) };
    }
    Value::nil()
}

/// `(ns-unalias ns sym)`: `ns` no longer has the alias `sym`. Returns nil.
///
/// # Safety
///
/// `ns` and `sym` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_unalias(ns: *mut Value, sym: *mut Value) -> *mut Value {
    let namespace = match unsafe { namespace_arg(ns) } {
        Ok(namespace) => namespace,
        Err(error) => return error,
    };
    match unsafe { symbol_arg(sym) } {
        Ok(alias) => {
            namespace.mappings().aliases.remove(alias);
            Value::nil()
        }
        Err(error) => error,
    }
}

/// `(alias alias target)` in the namespace `ns`: `alias` (a symbol) names
/// the namespace `target`; an alias naming another namespace is an error,
/// as in Clojure. Borrows its arguments; returns nil.
///
/// # Safety
///
/// `ns`, `alias` and `target` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_alias(ns: *mut Value, alias: *mut Value, target: *mut Value) -> *mut Value {
    let (namespace, target) = match (unsafe { namespace_arg(ns) }, unsafe { namespace_arg(target) }) {
        (Ok(namespace), Ok(target)) => (namespace, target),
        (Err(error), _) | (_, Err(error)) => return error,
    };
    let alias = match unsafe { symbol_arg(alias) } {
        Ok(alias) => alias,
        Err(error) => return error,
    };
    let mut mappings = namespace.mappings();
    match mappings.aliases.get(alias) {
        Some(existing) if *existing != target.name => {
            let message = format!(
                "Alias {alias} already exists in namespace {}, aliasing {existing}",
                namespace.name
            );
            drop(mappings);
            crate::error::raise(crate::error::Kind::IllegalState, &message)
        }
        _ => {
            mappings.aliases.insert(alias.to_string(), target.name.clone());
            Value::nil()
        }
    }
}

/// `refer-clojure`, before it refers what it chose: `ns` refers no var of
/// core's but those it is told to. Returns nil.
///
/// # Safety
///
/// `ns` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ns_choose_core(ns: *mut Value) -> *mut Value {
    unsafe {
        match namespace_arg(ns) {
            Ok(namespace) => {
                namespace.mappings().chose_core = true;
                Value::nil()
            }
            Err(error) => error,
        }
    }
}

/// `(remove-ns sym)`: the namespace `sym` names, no longer in the
/// registry; nil when there is none. `clojure.core` is not removed.
///
/// # Safety
///
/// `sym` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_remove_ns(sym: *mut Value) -> *mut Value {
    let name = match unsafe { symbol_arg(sym) } {
        Ok(name) => name,
        Err(error) => return error,
    };
    if name == CORE {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "Cannot remove clojure namespace");
    }
    let removed = registry().lock().unwrap_or_else(|e| e.into_inner()).remove(name);
    removed.map_or_else(Value::nil, namespace_value)
}

/// The libs loaded so far, by name, as Clojure's `*loaded-libs*`.
fn loaded_libs() -> &'static Mutex<BTreeSet<String>> {
    static LIBS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    LIBS.get_or_init(Default::default)
}

/// Record that the lib `name` (a string or symbol, borrowed) is loaded, as
/// an `ns` form does. Returns nil.
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_lib_loaded(name: *mut Value) -> *mut Value {
    unsafe {
        if let Some(name) = name_of(name) {
            loaded_libs().lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string());
        }
        Value::nil()
    }
}

/// The libs loaded so far, as a vector of symbols in order.
#[no_mangle]
pub extern "C" fn clorus_loaded_libs() -> *mut Value {
    let names: Vec<String> = loaded_libs().lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    let mut vector = crate::vector::clorus_vector_empty();
    for name in names {
        let sym = Value::symbol(&name);
        let next = unsafe { crate::collections::clorus_conj(vector, sym) };
        for owned in [vector, sym] {
            unsafe { crate::value::clorus_release(owned) };
        }
        vector = next;
    }
    vector
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn define(qualified: &str, value: i64) -> *mut Value {
        let var = Value::from_var(Box::into_raw(Box::new(crate::var::Var::new(
            qualified.to_string(),
            std::ptr::null_mut(),
        ))));
        let v = Value::long(value);
        unsafe { (*(*var).as_var()).set_root(v) };
        unsafe { crate::value::clorus_release(v) };
        intern(qualified, var);
        var
    }

    #[test]
    fn resolves_interned_aliased_referred_and_core_vars() {
        let own = unsafe { define("nstest.a/x", 1) };
        let other = unsafe { define("nstest.b/y", 2) };
        let core = unsafe { define("clojure.core/nstest-core-fn", 3) };
        let a = find_or_create("nstest.a");
        a.mappings().aliases.insert("b".into(), "nstest.b".into());
        a.mappings().refers.insert("why".into(), "nstest.b/y".into());
        assert_eq!(a.resolve("x"), Some(own));
        assert_eq!(a.resolve("b/y"), Some(other));
        assert_eq!(a.resolve("nstest.b/y"), Some(other));
        assert_eq!(a.resolve("why"), Some(other));
        assert_eq!(a.resolve("nstest-core-fn"), Some(core));
        assert_eq!(a.resolve("missing"), None);
        assert_eq!(a.resolve("b/missing"), None);
        for var in [own, other, core] {
            unsafe { crate::value::clorus_release(var) };
        }
    }

    #[test]
    fn a_var_of_its_own_replaces_a_referred_or_core_name_unless_core_left_it_out() {
        let core = unsafe { define("clojure.core/nstest-shadowed", 1) };
        let other = unsafe { define("nstest.e/lent", 2) };
        let ns = find_or_create("nstest.d");
        ns.mappings().refers.insert("lent".into(), "nstest.e/lent".into());
        assert_eq!(ns.replaced_by_intern("nstest-shadowed").as_deref(), Some("clojure.core/nstest-shadowed"));
        assert_eq!(ns.replaced_by_intern("lent").as_deref(), Some("nstest.e/lent"));
        assert_eq!(ns.replaced_by_intern("nothing-here"), None);
        // Once its own, a def of it again replaces nothing.
        let own = unsafe { define("nstest.d/nstest-shadowed", 3) };
        assert_eq!(ns.replaced_by_intern("nstest-shadowed"), None);
        // A core name refer-clojure left out, or ns-unmap took away.
        let chose = find_or_create("nstest.f");
        chose.mappings().chose_core = true;
        assert_eq!(chose.replaced_by_intern("nstest-shadowed"), None);
        let unmapped = find_or_create("nstest.g");
        unmapped.mappings().unmapped.insert("nstest-shadowed".into());
        assert_eq!(unmapped.replaced_by_intern("nstest-shadowed"), None);
        // Core's own names are its own.
        assert_eq!(find_or_create(CORE).replaced_by_intern("nstest-shadowed"), None);
        for var in [core, other, own] {
            unsafe { crate::value::clorus_release(var) };
        }
    }

    #[test]
    fn redefining_keeps_one_interned_var() {
        unsafe {
            let first = define("nstest.c/z", 1);
            intern("nstest.c/z", first);
            assert_eq!(find("nstest.c").unwrap().interned("z"), Some(first));
            let second = define("nstest.c/z", 2);
            assert_eq!(find("nstest.c").unwrap().interned("z"), Some(second));
            for var in [first, second] {
                crate::value::clorus_release(var);
            }
        }
    }

    #[test]
    fn a_namespace_keeps_its_metadata_and_a_removed_one_releases_what_it_held() {
        unsafe {
            let var = define("nstest.meta/v", 1);
            let empty = crate::map::clorus_map_empty();
            let (key, doc) = (Value::keyword("doc"), Value::string("about it"));
            let map = crate::collections::clorus_assoc(empty, key, doc);
            for owned in [empty, key, doc] {
                crate::value::clorus_release(owned);
            }
            let name = Value::symbol("nstest.meta");
            assert!(crate::value::tag_of(clorus_ns_reset_meta(name, map)) == ValueTag::Nil);
            let held = crate::value::header_of(map).refcount();
            let namespace = find("nstest.meta").unwrap();
            let meta = namespace.meta();
            assert_eq!(meta, map);
            crate::value::clorus_release(meta);
            namespace.reset_meta(Value::nil());
            assert!(crate::value::tag_of(namespace.meta()) == ValueTag::Nil);
            assert_eq!(crate::value::header_of(map).refcount(), held - 1);
            namespace.reset_meta(map);
            drop(namespace);

            let vars = crate::value::header_of(var).refcount();
            crate::value::clorus_release(clorus_remove_ns(name));
            assert_eq!(crate::value::header_of(var).refcount(), vars - 1);
            assert_eq!(crate::value::header_of(map).refcount(), held - 1);
            for owned in [var, map, name] {
                crate::value::clorus_release(owned);
            }
        }
    }
}
