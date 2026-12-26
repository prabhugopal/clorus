//! Classes as values, as Clojure has them: a class is named by a symbol
//! (`Long`, `user.Point`), and `class?`, `supers` and `bases` answer for
//! the host classes of the class table (`clorus_syntax::classes`) and for
//! the records and types the program defines.

use crate::value::{clorus_release, Value, ValueTag};
use clorus_syntax::classes;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// A record's, type's or interface's direct parents and everything it
/// inherits.
struct Defined {
    bases: Vec<&'static str>,
    ancestors: Vec<&'static str>,
    interface: bool,
}

fn defined() -> &'static RwLock<HashMap<String, Defined>> {
    static DEFINED: OnceLock<RwLock<HashMap<String, Defined>>> = OnceLock::new();
    DEFINED.get_or_init(Default::default)
}

/// Record the type `chain` (its name, then what it inherits, as
/// `type_chain` gives it) with its direct parents `bases`: redefining a
/// type replaces it, as in Clojure.
pub(crate) fn define(chain: &[&'static str], bases: Vec<&'static str>) {
    let Some((name, ancestors)) = chain.split_first() else { return };
    let mut defined = defined().write().unwrap_or_else(|e| e.into_inner());
    defined.insert(name.to_string(), Defined { bases, ancestors: ancestors.to_vec(), interface: false });
    drop(defined);
    crate::dispatch_cache::invalidate();
}

/// `(definterface Name ...)`: the interface `name` (a string, borrowed: its
/// qualified name, `my_app.core.Flush`) defined, as types that list it
/// implement it. Returns its class, the symbol naming it.
///
/// # Safety
///
/// `name` is a live value (`name` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_define_interface(name: *mut Value) -> *mut Value {
    if name.is_null() || unsafe { crate::value::tag_of(name) } != ValueTag::String {
        return crate::error::expected_but(name, "a string");
    }
    let name = unsafe { (*name).as_string() };
    let mut defined = defined().write().unwrap_or_else(|e| e.into_inner());
    defined.insert(name.to_string(), Defined { bases: Vec::new(), ancestors: Vec::new(), interface: true });
    drop(defined);
    crate::dispatch_cache::invalidate();
    Value::symbol(name)
}

/// Whether the class named `name` is an interface: a host one, or one a
/// definterface defined.
fn is_interface(name: &str) -> bool {
    classes::find(name).map_or_else(|| is_defined_interface(name), |c| c.interface)
}

/// Whether definterface defined the interface `name` (qualified).
pub(crate) fn is_defined_interface(name: &str) -> bool {
    defined().read().unwrap_or_else(|e| e.into_inner()).get(name).is_some_and(|d| d.interface)
}

/// The direct parents and ancestors of the class the symbol `c` names,
/// or None when it names none.
unsafe fn class_named(c: *mut Value) -> Option<(Vec<&'static str>, Vec<&'static str>)> {
    if c.is_null() || unsafe { crate::value::tag_of(c) } != ValueTag::Symbol {
        return None;
    }
    let name = unsafe { (*c).as_string() };
    if let Some(class) = classes::find(name) {
        return Some((class.bases(), class.ancestors()));
    }
    let defined = defined().read().unwrap_or_else(|e| e.into_inner());
    defined.get(name).map(|d| (d.bases.clone(), d.ancestors.clone()))
}

/// `(.name c args…)` on the class the symbol `c` names, as Java's
/// Class methods: its name (Clorus's: `Long`, `user.Point`, `long/1`),
/// whether it is an array or interface class, and whether a value is an
/// instance of it. None when `c` names no class, or for other methods.
pub(crate) unsafe fn method(c: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
    if c.is_null() || unsafe { crate::value::tag_of(c) } != ValueTag::Symbol {
        return None;
    }
    let class = unsafe { (*c).as_string() };
    let is_array = class.rsplit_once('/').is_some_and(|(_, dims)| !dims.is_empty() && dims.bytes().all(|b| b.is_ascii_digit()));
    if !is_array {
        (unsafe { class_named(c) })?;
    }
    // Java's simple name: after the package, and a nested class's without
    // its outer class's (`PersistentList$EmptyList` is `EmptyList`).
    let simple = class.rsplit('.').next().unwrap_or(class);
    let simple = simple.rsplit('$').next().unwrap_or(simple);
    Some(match (name, args) {
        ("getName" | "getCanonicalName" | "getTypeName", []) => Value::string(class),
        ("getSimpleName", []) => Value::string(simple),
        ("isArray", []) => Value::boolean(is_array),
        ("isInterface", []) => Value::boolean(is_interface(class)),
        ("isInstance", [x]) => {
            let name = Value::string(class);
            let result = unsafe { crate::protocols::clorus_instance_of(name, *x) };
            unsafe { clorus_release(name) };
            result
        }
        _ => return None,
    })
}

/// Symbols of `names`, conj'd onto `coll` (taken).
fn conj_symbols(mut coll: *mut Value, names: &[&str], conj: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value) -> *mut Value {
    for name in names {
        let symbol = Value::symbol(name);
        let next = unsafe { conj(coll, symbol) };
        unsafe { clorus_release(symbol) };
        unsafe { clorus_release(coll) };
        coll = next;
    }
    coll
}

/// `(class? x)`: does the symbol `x` name a class?
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_class(x: *mut Value) -> *mut Value {
    Value::boolean(unsafe { class_named(x) }.is_some())
}

/// `(supers c)`: the set of everything the class `c` inherits, or nil
/// when it inherits nothing.
///
/// # Safety
///
/// `c` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_class_supers(c: *mut Value) -> *mut Value {
    match unsafe { class_named(c) } {
        Some((_, ancestors)) if !ancestors.is_empty() => {
            conj_symbols(crate::set::clorus_set_empty(), &ancestors, crate::set::clorus_set_conj)
        }
        Some(_) => Value::nil(),
        None => crate::error::cast(c, "java.lang.Class"),
    }
}

/// `(bases c)`: the direct superclass and interfaces of the class `c`, as
/// a seq, or nil when it has none.
///
/// # Safety
///
/// `c` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_class_bases(c: *mut Value) -> *mut Value {
    match unsafe { class_named(c) } {
        Some((bases, _)) if !bases.is_empty() => {
            let vector = conj_symbols(crate::vector::clorus_vector_empty(), &bases, crate::vector::clorus_vector_conj);
            let seq = unsafe { crate::collections::clorus_seq(vector) };
            unsafe { clorus_release(vector) };
            seq
        }
        Some(_) => Value::nil(),
        None => crate::error::cast(c, "java.lang.Class"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_defined_classes() {
        let long = Value::symbol("Long");
        let is = unsafe { clorus_is_class(long) };
        assert!(unsafe { (*is).as_bool() });
        let supers = unsafe { clorus_class_supers(long) };
        assert_eq!(unsafe { crate::collections::clorus_count(supers) }, 3);
        unsafe { clorus_release(supers) };
        unsafe { clorus_release(long) };
        define(&["test.P", "IRecord", "Object"], vec!["Object", "IRecord"]);
        let p = Value::symbol("test.P");
        let bases = unsafe { clorus_class_bases(p) };
        assert_eq!(unsafe { crate::collections::clorus_count(bases) }, 2);
        unsafe { clorus_release(bases) };
        unsafe { clorus_release(p) };
        let not_class = Value::symbol("nope");
        let is = unsafe { clorus_is_class(not_class) };
        assert!(!unsafe { (*is).as_bool() });
        unsafe { clorus_release(not_class) };
    }
}
