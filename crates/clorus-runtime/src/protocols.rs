//! Protocols, as Clojure.
//!
//! An implementation is a function value registered under a method key
//! (`"ns/Protocol/method"`) and a type name. Calling a protocol method looks up
//! the implementation for the first argument's type, walking its type
//! chain (`Long`, then `Number`, then `Object`), and calls it with all the
//! arguments. A `reify` value carries its own implementations, which are
//! closures and so can capture locals.
//!
//! Built-in types are named by their Clojure class names without the
//! package (`String`, `Long`); a record, `deftype` or `reify` by its
//! namespace-qualified name (`user.Point`), kept in its map's `TypeInfo`.

use crate::value::{clorus_release, clorus_retain, runtime_error, Value, ValueTag};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// A retained function value, shared between threads like every Value.
struct Impl(*mut Value);
unsafe impl Send for Impl {}
unsafe impl Sync for Impl {}

/// method key -> type name -> implementation
type Registry = HashMap<String, HashMap<String, Impl>>;

fn registry() -> &'static RwLock<Registry> {
    static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

use crate::map::{ClorusHashMap, TypeInfo, TypeKind};
use std::sync::Arc;

unsafe fn string_of(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || (*val).tag() != ValueTag::String {
        return None;
    }
    // The string lives as long as `val`; callers use it while `val` is held.
    Some(std::mem::transmute::<&str, &'static str>((*val).as_string()))
}

/// The type of a record, `deftype` or `reify` instance, borrowed for as
/// long as `val` is held.
pub(crate) unsafe fn type_info(val: *mut Value) -> Option<&'static TypeInfo> {
    if val.is_null() || (*val).tag() != ValueTag::HashMap {
        return None;
    }
    let map = (*val).as_ptr() as *mut ClorusHashMap;
    (*map).type_info().map(|t| &*Arc::as_ptr(t))
}

/// The types `val` is an instance of, most specific first, as the classes
/// and interfaces Clojure dispatches on.
pub(crate) unsafe fn type_chain(val: *mut Value) -> Vec<&'static str> {
    if val.is_null() {
        return vec!["nil"];
    }
    if let Some(t) = type_info(val) {
        let name = t.name.as_str();
        return match t.kind {
            TypeKind::Record => vec![name, "IRecord", "IPersistentMap", "Associative", "Map", "Object"],
            TypeKind::Type | TypeKind::Reify => vec![name, "Object"],
        };
    }
    let builtin: &[&'static str] = match (*val).tag() {
        ValueTag::Nil => return vec!["nil"],
        ValueTag::Long => &["Long", "Number", "Comparable", "Object"],
        ValueTag::Double => &["Double", "Number", "Comparable", "Object"],
        ValueTag::Bool => &["Boolean", "Comparable", "Object"],
        ValueTag::String => &["String", "CharSequence", "Comparable", "Object"],
        ValueTag::Char => &["Character", "Comparable", "Object"],
        ValueTag::Keyword => &["Keyword", "Named", "IFn", "Comparable", "Object"],
        ValueTag::Symbol => &["Symbol", "Named", "IFn", "Comparable", "Object"],
        ValueTag::Vector => &[
            "PersistentVector", "IPersistentVector", "Sequential", "Associative", "IFn",
            "Collection", "Object",
        ],
        ValueTag::List => &["PersistentList", "IPersistentList", "ISeq", "Sequential", "Collection", "Object"],
        ValueTag::LazySeq => &["LazySeq", "ISeq", "Sequential", "Collection", "Object"],
        ValueTag::SeqNode | ValueTag::VectorSeq => &["ISeq", "Sequential", "Collection", "Object"],
        ValueTag::HashMap => &["PersistentHashMap", "IPersistentMap", "Associative", "Map", "IFn", "Object"],
        ValueTag::HashSet => &["PersistentHashSet", "IPersistentSet", "Set", "IFn", "Collection", "Object"],
        ValueTag::Function | ValueTag::MultiArityFunction => &["Fn", "IFn", "Object"],
        ValueTag::Atom => &["Atom", "IDeref", "Object"],
        ValueTag::Ref => &["Ref", "IDeref", "Object"],
        ValueTag::Agent => &["Agent", "IDeref", "Object"],
        ValueTag::Var => &["Var", "IDeref", "IFn", "Object"],
        ValueTag::Channel => &["Channel", "Object"],
        ValueTag::Exception => &["ExceptionInfo", "Throwable", "Object"],
        ValueTag::OpaquePointer => &["OpaquePointer", "Object"],
        ValueTag::Socket => &["Socket", "Object"],
        ValueTag::Regex => &["Pattern", "Object"],
        ValueTag::Namespace => &["Namespace", "Object"],
        ValueTag::Writer => &["Writer", "Object"],
        ValueTag::Transient => {
            let t = crate::transient::transient_of(val).expect("a transient");
            return vec![t.class_name(), "Object"];
        }
        ValueTag::Deferred => {
            let d = &*((*val).as_ptr() as *const crate::deferred::Deferred);
            return vec![d.class_name(), "clojure.lang.IDeref", "Object"];
        }
    };
    builtin.to_vec()
}

/// The class Clojure gives `val`, as its errors name it: `java.lang.Long`,
/// `clojure.lang.PersistentVector`, a record's or type's qualified name;
/// `nil` for nil.
pub(crate) unsafe fn class_name(val: *mut Value) -> String {
    if val.is_null() || (*val).tag() == ValueTag::Nil {
        return "nil".into();
    }
    if let Some(t) = type_info(val) {
        return t.name.clone();
    }
    let name = match (*val).tag() {
        ValueTag::Long => "java.lang.Long",
        ValueTag::Double => "java.lang.Double",
        ValueTag::Bool => "java.lang.Boolean",
        ValueTag::String => "java.lang.String",
        ValueTag::Char => "java.lang.Character",
        ValueTag::Regex => "java.util.regex.Pattern",
        ValueTag::HashMap if (*((*val).as_ptr() as *mut ClorusHashMap)).is_array_map() => "clojure.lang.PersistentArrayMap",
        ValueTag::HashMap if (*((*val).as_ptr() as *mut ClorusHashMap)).is_sorted() => "clojure.lang.PersistentTreeMap",
        ValueTag::HashSet if (*((*val).as_ptr() as *mut ClorusHashMap)).is_sorted() => "clojure.lang.PersistentTreeSet",
        ValueTag::SeqNode => "clojure.lang.Cons",
        ValueTag::VectorSeq => "clojure.lang.PersistentVector$ChunkedSeq",
        ValueTag::Function | ValueTag::MultiArityFunction => "clojure.lang.AFunction",
        ValueTag::Channel => "clojure.core.async.impl.channels.ManyToManyChannel",
        ValueTag::OpaquePointer | ValueTag::Socket => return format!("clorus.lang.{}", type_chain(val)[0]),
        ValueTag::Deferred => return type_chain(val)[0].to_string(),
        ValueTag::Writer => return crate::writer::writer_of(val).map_or("java.io.Writer", |w| w.class_name()).to_string(),
        ValueTag::Transient => return type_chain(val)[0].to_string(),
        _ => return format!("clojure.lang.{}", type_chain(val)[0]),
    };
    name.to_string()
}

/// The simple name of `val`'s class, as Java's `getSimpleName`: `Long`,
/// `PersistentArrayMap`, `TransientVector`, a type's own name.
pub(crate) unsafe fn simple_class_name(val: *mut Value) -> String {
    let name = class_name(val);
    name.rsplit(['.', '$']).next().unwrap_or(&name).to_string()
}

/// Clojure's error for `val` used as a `target` it is not (a class name:
/// `java.lang.Number`, `clojure.lang.IFn`).
pub(crate) fn cast_error(val: *mut Value, target: &str) -> *mut Value {
    let class = unsafe { class_name(val) };
    crate::value::runtime_error(&format!("class {class} cannot be cast to class {target}"), Value::nil())
}

/// `(cast-error x target)`: the exception for `x` used as `target` (a
/// string). Borrows both.
#[no_mangle]
pub extern "C" fn clorus_cast_error(val: *mut Value, target: *mut Value) -> *mut Value {
    let target = unsafe {
        if !target.is_null() && (*target).tag() == ValueTag::String { (*target).as_string().to_string() } else { "Object".into() }
    };
    cast_error(val, &target)
}

/// `(.-field x)`: the field of a record or type instance, by its keyword;
/// what has no such field raises Clojure's error. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_field(val: *mut Value, field: *mut Value) -> *mut Value {
    unsafe {
        let name = if !field.is_null() && (*field).tag() == ValueTag::Keyword {
            crate::string::value_to_print_string(field).trim_start_matches(':').to_string()
        } else {
            crate::string::value_to_print_string(field)
        };
        if let Some(info) = type_info(val) {
            if info.fields.iter().any(|f| *f == name) {
                let map = &*((*val).as_ptr() as *const ClorusHashMap);
                return match map.lookup(field) {
                    Ok(Some(found)) => crate::interfaces::retained(found),
                    Ok(None) => Value::nil(),
                    Err(exception) => exception,
                };
            }
        }
        crate::value::runtime_error(
            &format!("No matching field found: {name} for class {}", class_name(val)),
            Value::nil(),
        )
    }
}

/// `x`'s class name, a string. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_class_name(val: *mut Value) -> *mut Value {
    Value::string(&unsafe { class_name(val) })
}

/// The implementation of `key` for `val`, borrowed: the value's own
/// (reify) methods first, then the registry along the type chain.
/// A reify instance's own methods map, if `val` is one.
unsafe fn own_methods(val: *mut Value) -> Option<*mut ClorusHashMap> {
    let methods = type_info(val)?.methods;
    if methods.is_null() || (*methods).tag() != ValueTag::HashMap {
        return None;
    }
    Some((*methods).as_ptr() as *mut ClorusHashMap)
}

unsafe fn find_impl(key: &str, val: *mut Value) -> Option<*mut Value> {
    if let Some(methods) = own_methods(val) {
        let name = Value::string(key);
        let found = (*methods).get_entry(name);
        clorus_release(name);
        if found.is_some() {
            return found;
        }
    }
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    let by_type = registry.get(key)?;
    type_chain(val).into_iter().find_map(|t| by_type.get(t).map(|f| f.0))
}

/// Call `target`'s implementation of a host interface method (`key` such as
/// "clojure.lang.IDeref/deref", implemented by a deftype or reify), if it
/// has one: the runtime's deref and realized? consult these.
pub(crate) unsafe fn invoke_host(key: &str, target: *mut Value) -> Option<*mut Value> {
    let implementation = find_impl(key, target)?;
    Some(crate::function::clorus_function_call(implementation, &target, 1))
}

unsafe fn items_of(coll: *mut Value) -> Vec<*mut Value> {
    let count = crate::collections::clorus_count(coll);
    (0..count).map(|i| crate::collections::clorus_nth(coll, i)).collect()
}

/// Register `implementation` (a function value) for `(protocol/method,
/// type)`, replacing any earlier one, as re-extending does in Clojure.
/// Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_protocol_extend(
    key: *mut Value,
    type_name: *mut Value,
    implementation: *mut Value,
) -> *mut Value {
    unsafe {
        let (Some(key), Some(type_name)) = (string_of(key), string_of(type_name)) else {
            return runtime_error("protocol extend: method and type must be strings", Value::nil());
        };
        clorus_retain(implementation);
        let mut registry = registry().write().unwrap_or_else(|e| e.into_inner());
        let previous = registry
            .entry(key.to_string())
            .or_default()
            .insert(type_name.to_string(), Impl(implementation));
        drop(registry);
        if let Some(previous) = previous {
            clorus_release(previous.0);
        }
        Value::nil()
    }
}

/// Call protocol method `key` ("ns/Protocol/method") with the arguments in
/// `args` (a sequential collection); the first is the dispatch value.
/// Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_protocol_invoke(key: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let Some(key) = string_of(key) else {
            return runtime_error("protocol invoke: method key must be a string", Value::nil());
        };
        let items = items_of(args);
        let result = match items.first() {
            None => runtime_error(&format!("Wrong number of args (0) passed to: {key}"), Value::nil()),
            Some(&instance) => match find_impl(key, instance) {
                Some(implementation) => crate::function::clorus_function_call(
                    implementation,
                    items.as_ptr(),
                    items.len() as i32,
                ),
                None => {
                    let (protocol, method) = key.rsplit_once('/').unwrap_or(("", key));
                    let class = type_chain(instance)[0];
                    runtime_error(
                        &format!(
                            "No implementation of method: :{method} of protocol: #'{protocol} found for class: {class}"
                        ),
                        Value::nil(),
                    )
                }
            },
        };
        for item in items {
            clorus_release(item);
        }
        result
    }
}

/// Does `val` satisfy `protocol` (a protocol name): is any method of it
/// implemented for `val`'s type chain or by `val` itself?
#[no_mangle]
pub extern "C" fn clorus_protocol_satisfies(protocol: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        let Some(protocol) = string_of(protocol) else {
            return runtime_error("satisfies?: expected a protocol", Value::nil());
        };
        let prefix = format!("{protocol}/");
        if let Some(methods) = own_methods(val) {
            let own = (*methods)
                .entries_iter()
                .into_iter()
                .any(|(k, _)| string_of(k).is_some_and(|k| k.starts_with(&prefix)));
            if own {
                return Value::boolean(true);
            }
        }
        let chain = type_chain(val);
        let registry = registry().read().unwrap_or_else(|e| e.into_inner());
        let found = registry
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .any(|(_, by_type)| chain.iter().any(|t| by_type.contains_key(*t)));
        Value::boolean(found)
    }
}

/// Is `protocol` extended to the type named `type_name` (exactly)?
#[no_mangle]
pub extern "C" fn clorus_protocol_extends(protocol: *mut Value, type_name: *mut Value) -> *mut Value {
    unsafe {
        let (Some(protocol), Some(type_name)) = (string_of(protocol), string_of(type_name)) else {
            return runtime_error("extends?: expected a protocol and a type", Value::nil());
        };
        let prefix = format!("{protocol}/");
        let registry = registry().read().unwrap_or_else(|e| e.into_inner());
        let found = registry
            .iter()
            .any(|(key, by_type)| key.starts_with(&prefix) && by_type.contains_key(type_name));
        Value::boolean(found)
    }
}

/// The type name of `val`, as a string: its record or type name, or its
/// Clojure class name without the package.
#[no_mangle]
pub extern "C" fn clorus_type_name(val: *mut Value) -> *mut Value {
    unsafe {
        if val.is_null() || (*val).tag() == ValueTag::Nil {
            return Value::nil();
        }
        Value::string(type_chain(val)[0])
    }
}

/// Is `val` an instance of the type named `type_name` (a string), counting
/// the types it inherits from?
#[no_mangle]
pub extern "C" fn clorus_instance_of(type_name: *mut Value, val: *mut Value) -> *mut Value {
    unsafe {
        let Some(type_name) = string_of(type_name) else {
            return runtime_error("instance?: expected a type", Value::nil());
        };
        if val.is_null() || (*val).tag() == ValueTag::Nil {
            return Value::boolean(false);
        }
        Value::boolean(type_chain(val).contains(&type_name))
    }
}

/// A new type, as an empty instance of it: `kind` is `:record`, `:type` or
/// `:reify`, `name` its qualified name, `fields` a vector of keywords,
/// `methods` (reify only) a map of method key to function, and `invoke`
/// the function calling an instance runs, or nil. Constructors merge field
/// values into it. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_define_type(
    kind: *mut Value,
    name: *mut Value,
    fields: *mut Value,
    methods: *mut Value,
    invoke: *mut Value,
) -> *mut Value {
    unsafe {
        let kind_name = (!kind.is_null() && (*kind).tag() == ValueTag::Keyword).then(|| (*kind).as_keyword());
        let kind = match kind_name {
            Some("record") => TypeKind::Record,
            Some("type") => TypeKind::Type,
            Some("reify") => TypeKind::Reify,
            _ => return runtime_error("define type: kind must be :record, :type or :reify", Value::nil()),
        };
        let Some(name) = string_of(name) else {
            return runtime_error("define type: name must be a string", Value::nil());
        };
        let mut field_names = Vec::new();
        for field in items_of(fields) {
            if !field.is_null() && (*field).tag() == ValueTag::Keyword {
                field_names.push((*field).as_keyword().to_string());
            }
            clorus_release(field);
        }
        let owned = |val: *mut Value| {
            if val.is_null() || (*val).tag() == ValueTag::Nil {
                std::ptr::null_mut()
            } else {
                clorus_retain(val);
                val
            }
        };
        let info = TypeInfo {
            name: name.to_string(),
            kind,
            fields: field_names,
            methods: owned(methods),
            invoke: owned(invoke),
        };
        let map = ClorusHashMap::empty_typed(Some(Arc::new(info)));
        Value::from_ptr(ValueTag::HashMap, map as *mut u8)
    }
}

/// An instance of the type `prototype` (from `clorus_define_type`): each
/// declared field from `fields` (nil when absent), then `fields`' other
/// entries. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_new_instance(prototype: *mut Value, fields: *mut Value) -> *mut Value {
    unsafe {
        let Some(info) = type_info(prototype) else {
            return runtime_error("new instance: not a type", Value::nil());
        };
        let proto_map = (*prototype).as_ptr() as *mut ClorusHashMap;
        let source = (!fields.is_null() && (*fields).tag() == ValueTag::HashMap)
            .then(|| (*fields).as_ptr() as *mut ClorusHashMap);
        // The declared fields in order (nil when absent), then the rest.
        let mut entries: Vec<(*mut Value, *mut Value)> = Vec::new();
        for field in &info.fields {
            let key = Value::keyword(field);
            let val = source.and_then(|m| (*m).get_entry(key)).unwrap_or(std::ptr::null_mut());
            entries.push((key, if val.is_null() { Value::nil() } else { crate::value::clorus_retain(val); val }));
        }
        if let Some(source) = source {
            for (key, val) in (*source).entries_iter() {
                let declared = (*key).tag() == ValueTag::Keyword && info.fields.iter().any(|f| f == (*key).as_keyword());
                if !declared {
                    crate::value::clorus_retain(key);
                    crate::value::clorus_retain(val);
                    entries.push((key, val));
                }
            }
        }
        (*proto_map).retain();
        let mut map = Ok(proto_map);
        for &(key, val) in &entries {
            if let Ok(current) = map {
                map = ClorusHashMap::assoc(current, key, val);
                crate::map::release_map(current);
            }
        }
        for (key, val) in entries {
            clorus_release(key);
            clorus_release(val);
        }
        match map {
            Ok(map) => Value::from_ptr(ValueTag::HashMap, map as *mut u8),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_type_chains() {
        unsafe {
            let n = Value::long(1);
            assert_eq!(type_chain(n)[..2], ["Long", "Number"]);
            clorus_release(n);
            assert_eq!(type_chain(std::ptr::null_mut()), vec!["nil"]);
        }
    }

}
