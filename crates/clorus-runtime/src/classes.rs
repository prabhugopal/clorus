//! Classes as values, as Clojure has them: a class is named by a symbol
//! (`Long`, `user.Point`), and `class?`, `supers` and `bases` answer for
//! the host classes of the class table (`clorus_syntax::classes`) and for
//! the records and types the program defines.

use crate::value::{clorus_release, Value, ValueTag};
use clorus_syntax::classes;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// A record's or type's direct parents and everything it inherits.
struct Defined {
    bases: Vec<&'static str>,
    ancestors: Vec<&'static str>,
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
    defined.insert(name.to_string(), Defined { bases, ancestors: ancestors.to_vec() });
}

/// The direct parents and ancestors of the class the symbol `c` names,
/// or None when it names none.
unsafe fn class_named(c: *mut Value) -> Option<(Vec<&'static str>, Vec<&'static str>)> {
    if c.is_null() || (*c).tag() != ValueTag::Symbol {
        return None;
    }
    let name = (*c).as_string();
    if let Some(class) = classes::find(name) {
        return Some((class.bases(), class.ancestors()));
    }
    let defined = defined().read().unwrap_or_else(|e| e.into_inner());
    defined.get(name).map(|d| (d.bases.clone(), d.ancestors.clone()))
}

/// Symbols of `names`, conj'd onto `coll` (taken).
fn conj_symbols(mut coll: *mut Value, names: &[&str], conj: extern "C" fn(*mut Value, *mut Value) -> *mut Value) -> *mut Value {
    for name in names {
        let symbol = Value::symbol(name);
        let next = conj(coll, symbol);
        clorus_release(symbol);
        clorus_release(coll);
        coll = next;
    }
    coll
}

/// `(class? x)`: does the symbol `x` name a class?
#[no_mangle]
pub extern "C" fn clorus_is_class(x: *mut Value) -> *mut Value {
    Value::boolean(unsafe { class_named(x) }.is_some())
}

/// `(supers c)`: the set of everything the class `c` inherits, or nil
/// when it inherits nothing.
#[no_mangle]
pub extern "C" fn clorus_class_supers(c: *mut Value) -> *mut Value {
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
#[no_mangle]
pub extern "C" fn clorus_class_bases(c: *mut Value) -> *mut Value {
    match unsafe { class_named(c) } {
        Some((bases, _)) if !bases.is_empty() => {
            let vector = conj_symbols(crate::vector::clorus_vector_empty(), &bases, crate::vector::clorus_vector_conj);
            let seq = crate::collections::clorus_seq(vector);
            clorus_release(vector);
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
        let is = clorus_is_class(long);
        assert!(unsafe { (*is).as_bool() });
        let supers = clorus_class_supers(long);
        assert_eq!(crate::collections::clorus_count(supers), 3);
        clorus_release(supers);
        clorus_release(long);
        define(&["test.P", "IRecord", "Object"], vec!["Object", "IRecord"]);
        let p = Value::symbol("test.P");
        let bases = clorus_class_bases(p);
        assert_eq!(crate::collections::clorus_count(bases), 2);
        clorus_release(bases);
        clorus_release(p);
        let not_class = Value::symbol("nope");
        let is = clorus_is_class(not_class);
        assert!(!unsafe { (*is).as_bool() });
        clorus_release(not_class);
    }
}
