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

use crate::value::{clorus_release, clorus_retain, Value, ValueTag};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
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

use crate::interfaces::{Counted, ILookup, Indexed, Raises, Seqable, ValueType};
use crate::map::{ClorusHashMap, FieldType, TypeInfo, TypeKind};
use std::sync::Arc;

unsafe fn string_of(val: *mut Value) -> Option<&'static str> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::String {
        return None;
    }
    // The string lives as long as `val`; callers use it while `val` is held.
    Some(unsafe { std::mem::transmute::<&str, &'static str>((*val).as_string()) })
}

/// The type of a record, `deftype` or `reify` instance, borrowed for as
/// long as `val` is held.
pub(crate) unsafe fn type_info(val: *mut Value) -> Option<&'static TypeInfo> {
    if unsafe { crate::record::is_record(val) } {
        return Some(unsafe { crate::record::of(val) }.info());
    }
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::HashMap {
        return None;
    }
    let map = unsafe { (*val).as_ptr() } as *mut ClorusHashMap;
    (unsafe { (*map).type_info() }).map(|t| unsafe { &*Arc::as_ptr(t) })
}

/// The types `val` is an instance of, most specific first, as the classes
/// and interfaces Clojure dispatches on and `instance?` answers for: its
/// class's simple name (a record's or type's qualified name), then what it
/// inherits, from the class table (`clorus_syntax::classes`).
pub(crate) unsafe fn type_chain(val: *mut Value) -> Cow<'static, [&'static str]> {
    if val.is_null() {
        return Cow::Borrowed(&["nil"]);
    }
    if let Some(t) = unsafe { type_info(val) } {
        let head = interned(t.name.clone());
        return match t.kind {
            // A record is a map, and what it was declared to implement.
            TypeKind::Record => {
                let mut parents = vec!["IRecord", "IPersistentMap", "Map", "IObj"];
                parents.extend(unsafe { t.interfaces() });
                let mut chain = vec![head];
                chain.extend(inheriting(&parents));
                Cow::Owned(chain)
            }
            TypeKind::Type | TypeKind::Reify => {
                let mut chain = vec![head];
                chain.extend(inheriting(&unsafe { t.interfaces() }));
                Cow::Owned(chain)
            }
            TypeKind::Exception => Cow::Borrowed(host_chain(head)),
        };
    }
    match unsafe { class_head(val) } {
        Head::Name(class) => Cow::Borrowed(host_chain(class)),
        Head::Fixed(chain) => Cow::Borrowed(chain),
        Head::Chain(chain) => Cow::Owned(chain),
    }
}

/// What names a built-in value's class: its class's name, whose chain the
/// class table gives, or a chain of its own.
pub(crate) enum Head {
    Name(&'static str),
    Fixed(&'static [&'static str]),
    Chain(Vec<&'static str>),
}

/// The class of `val`, a value of no record, type or reify (see
/// `type_chain`), found without building its chain.
pub(crate) unsafe fn class_head(val: *mut Value) -> Head {
    if val.is_null() {
        return Head::Fixed(&["nil"]);
    }
    let class = match unsafe { crate::value::tag_of(val) } {
        ValueTag::Nil => return Head::Fixed(&["nil"]),
        ValueTag::Record => interned(unsafe { crate::record::of(val) }.info().name.clone()),
        ValueTag::Long => (unsafe { crate::value::header_of(val) }).narrow().map_or("Long", crate::value::Narrow::class),
        ValueTag::BigInt => "BigInt",
        ValueTag::Ratio => "Ratio",
        ValueTag::Decimal => "BigDecimal",
        ValueTag::Double => "Double",
        ValueTag::Bool => "Boolean",
        ValueTag::String => "String",
        ValueTag::Char => "Character",
        ValueTag::Keyword => "Keyword",
        ValueTag::Symbol => "Symbol",
        ValueTag::Vector if unsafe { crate::vector::is_typed(val) } => "Vec",
        // An entry of a map (its seq, find): a vector of two, as Clojure's.
        ValueTag::Vector if unsafe { crate::value::header_of(val) }.is_map_entry() => "MapEntry",
        ValueTag::Vector => "PersistentVector",
        ValueTag::List if unsafe { crate::interfaces::count(val) } == Ok(0) => "PersistentList$EmptyList",
        ValueTag::List => "PersistentList",
        ValueTag::LazySeq => "LazySeq",
        ValueTag::SeqNode => "Cons",
        ValueTag::VectorSeq => "PersistentVector$ChunkedSeq",
        ValueTag::Range => "LongRange",
        ValueTag::NativeSeq => (unsafe { crate::native_seq::kind_of(val) }).class,
        ValueTag::Chunk => "ArrayChunk",
        ValueTag::ChunkBuffer => "ChunkBuffer",
        ValueTag::ChunkedCons => "ChunkedCons",
        ValueTag::HashMap => {
            let map = unsafe { &*((*val).as_ptr() as *const ClorusHashMap) };
            if map.is_sorted() {
                "PersistentTreeMap"
            } else if map.is_array_map() {
                "PersistentArrayMap"
            } else {
                "PersistentHashMap"
            }
        }
        ValueTag::HashSet => {
            if unsafe { (*((*val).as_ptr() as *const ClorusHashMap)).is_sorted() } {
                "PersistentTreeSet"
            } else {
                "PersistentHashSet"
            }
        }
        ValueTag::Function | ValueTag::MultiArityFunction => "Fn",
        ValueTag::Atom => "Atom",
        ValueTag::Ref => "Ref",
        ValueTag::Agent => "Agent",
        ValueTag::Var => "Var",
        ValueTag::Channel => "Channel",
        ValueTag::Exception => "ExceptionInfo",
        ValueTag::Regex => "Pattern",
        ValueTag::Uuid => "UUID",
        ValueTag::Inst => "Date",
        ValueTag::Namespace => "Namespace",
        ValueTag::Writer => simple_name(unsafe { crate::writer::writer_of(val) }.map_or("java.io.Writer", |w| w.class_name())),
        ValueTag::Reader => (unsafe { crate::input::reader_of(val) }).expect("a reader").class_name(),
        ValueTag::Host => (unsafe { crate::host::host_of(val) }).expect("a host object").class(),
        ValueTag::Array => {
            return Head::Chain(unsafe { vec![crate::array::array_of(val).expect("an array").class_symbol(), "Object"] });
        }
        ValueTag::Transient => {
            let t = unsafe { crate::transient::transient_of(val) }.expect("a transient");
            let mut chain = vec![simple_name(t.class_name())];
            chain.extend(inheriting(t.interfaces()));
            return Head::Chain(chain);
        }
        ValueTag::Deferred => {
            let d = unsafe { &*((*val).as_ptr() as *const crate::deferred::Deferred) };
            let mut chain = vec![simple_name(d.class_name())];
            chain.extend(inheriting(d.interfaces()));
            return Head::Chain(chain);
        }
    };
    Head::Name(class)
}

/// What a class implementing `parents` inherits, Object last.
fn inheriting(parents: &[&'static str]) -> Vec<&'static str> {
    let mut chain = Vec::new();
    clorus_syntax::classes::expand(parents, &mut chain);
    chain.push("Object");
    chain
}

/// A host class from the class table, then everything it inherits,
/// computed once for each class. A class the table does not name is
/// itself and Object.
pub(crate) fn host_chain(class: &'static str) -> &'static [&'static str] {
    static CHAINS: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    let chains = CHAINS.get_or_init(|| {
        clorus_syntax::classes::CLASSES
            .iter()
            .map(|c| {
                let mut chain = vec![c.name];
                chain.extend(c.ancestors());
                (c.name, chain)
            })
            .collect()
    });
    match chains.get(class) {
        Some(chain) => chain,
        None => Box::leak(vec![class, "Object"].into_boxed_slice()),
    }
}

/// A class's name without its package: `clojure.lang.Delay` -> `Delay`.
/// `name`, stored once for the life of the program: the names of classes
/// made at run time (an array's, `java.lang.String/1`), as a type chain
/// holds them. Each distinct name is kept once.
pub(crate) fn interned(name: String) -> &'static str {
    static NAMES: std::sync::Mutex<Option<std::collections::HashSet<&'static str>>> = std::sync::Mutex::new(None);
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let names = names.get_or_insert_with(Default::default);
    match names.get(name.as_str()) {
        Some(&existing) => existing,
        None => {
            let leaked: &'static str = Box::leak(name.into_boxed_str());
            names.insert(leaked);
            leaked
        }
    }
}

fn simple_name(class: &'static str) -> &'static str {
    class.rsplit('.').next().unwrap_or(class)
}

/// The class Clojure gives `val`, as its errors name it: `java.lang.Long`,
/// `clojure.lang.PersistentVector`, a record's or type's qualified name;
/// `nil` for nil.
pub(crate) unsafe fn class_name(val: *mut Value) -> String {
    if val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil {
        return "nil".into();
    }
    if let Some(t) = unsafe { type_info(val) } {
        return t.name.clone();
    }
    let name = match unsafe { crate::value::tag_of(val) } {
        ValueTag::Long => "java.lang.Long",
        ValueTag::BigInt => "clojure.lang.BigInt",
        ValueTag::Ratio => "clojure.lang.Ratio",
        ValueTag::Decimal => "java.math.BigDecimal",
        ValueTag::Double => "java.lang.Double",
        ValueTag::Bool => "java.lang.Boolean",
        ValueTag::String => "java.lang.String",
        ValueTag::Char => "java.lang.Character",
        ValueTag::Regex => "java.util.regex.Pattern",
        ValueTag::Uuid => "java.util.UUID",
        ValueTag::Inst => "java.util.Date",
        ValueTag::Function | ValueTag::MultiArityFunction => "clojure.lang.AFunction",
        ValueTag::Channel => "clojure.core.async.impl.channels.ManyToManyChannel",
        ValueTag::Deferred => unsafe { (*((*val).as_ptr() as *const crate::deferred::Deferred)).class_name() },
        ValueTag::Writer => return unsafe { crate::writer::writer_of(val) }.map_or("java.io.Writer", |w| w.class_name()).to_string(),
        ValueTag::Vector if unsafe { crate::vector::is_typed(val) } => "clojure.core.Vec",
        ValueTag::Reader => {
            let class = unsafe { crate::input::reader_of(val) }.expect("a reader").class_name();
            return clorus_syntax::classes::find(class).map_or(class.to_string(), |c| format!("{}.{}", c.package, c.name));
        }
        ValueTag::Host => (unsafe { crate::host::host_of(val) }).expect("a host object").class(),
        ValueTag::Transient => (unsafe { crate::transient::transient_of(val) }).expect("a transient").class_name(),
        ValueTag::Array => return unsafe { crate::array::array_of(val) }.expect("an array").class_name(),
        _ => return unsafe { format!("clojure.lang.{}", type_chain(val)[0]) },
    };
    name.to_string()
}

/// The simple name of `val`'s class, as Java's `getSimpleName`: `Long`,
/// `PersistentArrayMap`, `TransientVector`, a type's own name.
pub(crate) unsafe fn simple_class_name(val: *mut Value) -> String {
    let name = unsafe { class_name(val) };
    name.rsplit(['.', '$']).next().unwrap_or(&name).to_string()
}

/// Whether `val` is a value tagged `tag`.
unsafe fn is_tag(val: *mut Value, tag: ValueTag) -> bool {
    !val.is_null() && unsafe { crate::value::tag_of(val) } == tag
}

/// Clojure's error for `val` used as a `target` it is not (a class name:
/// `java.lang.Number`, `clojure.lang.IFn`).
pub(crate) fn cast_error(val: *mut Value, target: &str) -> *mut Value {
    crate::error::cast(val, target)
}

/// `(cast-error x target)`: the exception for `x` used as `target` (a
/// string). Borrows both.
///
/// # Safety
///
/// `val` and `target` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_cast_error(val: *mut Value, target: *mut Value) -> *mut Value {
    let target = unsafe {
        if !target.is_null() && crate::value::tag_of(target) == ValueTag::String { (*target).as_string().to_string() } else { "Object".into() }
    };
    cast_error(val, &target)
}

/// `(.-field x)`: the field of a record or type instance, by its keyword;
/// what has no such field raises Clojure's error. Borrows its arguments.
///
/// # Safety
///
/// `val` and `field` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_field(val: *mut Value, field: *mut Value) -> *mut Value {
    if unsafe { crate::record::is_record(val) } {
        if let Some(at) = (!field.is_null()).then(|| unsafe { crate::record::of(val) }.info().field_index(field)).flatten() {
            return unsafe { crate::record::of(val).field(at) };
        }
        let name = unsafe { crate::string::value_to_print_string(field) };
        let name = name.trim_start_matches(':');
        if let Some(at) = unsafe { crate::record::of(val) }.info().fields.iter().position(|f| f == name) {
            return unsafe { crate::record::of(val).field(at) };
        }
        return crate::error::raise(crate::error::Kind::IllegalArgument, &format!("no field {name} in {}", crate::error::described(val)));
    }
    // A keyword names a declared field by its position: the record's or
    // type's map keeps its fields first, in order.
    if let (Some(info), false) = (unsafe { type_info(val) }, field.is_null()) {
        if unsafe { crate::value::tag_of(field) } == ValueTag::Keyword {
            if let Some(at) = info.field_index(field) {
                let map = unsafe { &*((*val).as_ptr() as *const ClorusHashMap) };
                if let Some(found) = map.entry_at(at, field) {
                    return unsafe { crate::interfaces::retained(found) };
                }
            }
        }
    }
    let name: std::borrow::Cow<str> = if !field.is_null() && unsafe { crate::value::tag_of(field) } == ValueTag::Keyword {
        std::borrow::Cow::Borrowed(unsafe { (*field).as_keyword() }.trim_start_matches(':'))
    } else {
        std::borrow::Cow::Owned(unsafe { crate::string::value_to_print_string(field) })
    };
    if let Some(info) = unsafe { type_info(val) } {
        if info.fields.iter().any(|f| **f == *name) {
            let map = unsafe { &*((*val).as_ptr() as *const ClorusHashMap) };
            return match map.lookup(field) {
                Ok(Some(found)) => unsafe { crate::interfaces::retained(found) },
                Ok(None) => Value::nil(),
                Err(exception) => exception,
            };
        }
    }
    // A Rust value's public field, which the bridge gives it as `-name`.
    if let Some(result) = unsafe { crate::host::host_of(val) }.and_then(|object| unsafe { object.method(val, &format!("-{name}"), &[]) }) {
        return result;
    }
    crate::error::raise(crate::error::Kind::IllegalArgument, &format!("no field {name} in {}", crate::error::described(val)))
}

/// Is `val` an instance of the type whose empty instance is `prototype`?
/// Constant time: instances share their type's `TypeInfo`. Borrows both.
///
/// # Safety
///
/// `val` and `prototype` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_same_type(val: *mut Value, prototype: *mut Value) -> *mut Value {
    let same = unsafe {
        match (type_info(val), type_info(prototype)) {
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            _ => false,
        }
    };
    Value::boolean(same)
}

/// `x`'s class name, a string. Borrows `x`.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_class_name(val: *mut Value) -> *mut Value {
    Value::string(&unsafe { class_name(val) })
}

/// A reify instance's own methods map, if `val` is one.
unsafe fn own_methods(val: *mut Value) -> Option<*mut ClorusHashMap> {
    unsafe { methods_of(type_info(val)?) }
}

/// A reify type's own methods map, if `info` is one.
unsafe fn methods_of(info: &TypeInfo) -> Option<*mut ClorusHashMap> {
    let methods = info.methods;
    if methods.is_null() || unsafe { crate::value::tag_of(methods) } != ValueTag::HashMap {
        return None;
    }
    Some(unsafe { (*methods).as_ptr() } as *mut ClorusHashMap)
}

/// The names of the methods of `protocol` that `val`'s own type defines
/// (a `reify`'s, a `deftype`'s inline methods); None for a value whose type
/// defines none.
pub(crate) unsafe fn own_method_names(val: *mut Value, protocol: &str) -> Option<Vec<String>> {
    let prefix = format!("{protocol}/");
    let names: Vec<String> = match unsafe { own_methods(val) } {
        Some(methods) => (unsafe { (*methods)
            .entries_iter() })
            .into_iter()
            .filter_map(|(k, _)| unsafe { string_of(k) }?.strip_prefix(&prefix).map(str::to_string))
            .collect(),
        // A deftype's or record's, registered for its type by name (its
        // inline methods, or extend-type's).
        None => {
            let info = unsafe { type_info(val) }?;
            let registry = registry().read().unwrap_or_else(|e| e.into_inner());
            registry
                .iter()
                .filter(|(_, types)| types.contains_key(&info.name))
                .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_string))
                .collect()
        }
    };
    (!names.is_empty()).then_some(names)
}

/// Call protocol method `key` (`protocol/method`) with `args`, borrowed,
/// the first the dispatch value: its result, or the exception raised.
pub(crate) unsafe fn invoke_keyed(key: &str, args: &[*mut Value]) -> *mut Value {
    let key = Value::string(key);
    let result = unsafe { invoke_with(key, args) };
    unsafe { clorus_release(key) };
    result
}

/// The implementation of `key` by `val`'s own type (a `deftype`'s or
/// `reify`'s method), borrowed; None for other values.
pub(crate) unsafe fn own_implementation(val: *mut Value, key: &str) -> Option<*mut Value> {
    unsafe { type_info(val)?.implementation(key) }
}

/// The implementation of `key` registered for the type named `type_name`.
fn registered(key: &str, type_name: &str) -> Option<*mut Value> {
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    registry.get(key)?.get(type_name).map(|f| f.0)
}

/// The method named `name` that `val`'s type implements (a `deftype`'s,
/// record's or `reify`'s method of any protocol or interface), as Java
/// finds the method `(.name val)` calls; owned. None for other values.
pub(crate) unsafe fn method_named(val: *mut Value, name: &str) -> Option<*mut Value> {
    let info = unsafe { type_info(val) }?;
    let suffix = format!("/{name}");
    let named = |key: &str| key.ends_with(&suffix);
    if let Some(methods) = unsafe { methods_of(info) } {
        for (key, method) in unsafe { (*methods).entries_iter() } {
            if !key.is_null() && unsafe { crate::value::tag_of(key) } == ValueTag::String && named(unsafe { (*key).as_string() }) {
                unsafe { crate::value::clorus_retain(method) };
                return Some(method);
            }
        }
    }
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    registry.iter().filter(|(key, _)| named(key)).find_map(|(_, by_type)| by_type.get(&info.name)).map(|f| {
        unsafe { crate::value::clorus_retain(f.0) };
        f.0
    })
}

/// The implementation of `key` for `val`, borrowed: the value's own
/// (reify) methods first, then the registry along the type chain, its own
/// type's name first. Remembered for `val`'s type (see `dispatch_cache`)
/// when `key` lives as long as the program.
unsafe fn find_impl(key: &str, val: *mut Value) -> Option<*mut Value> {
    unsafe { find_impl_keyed(key, None, val) }
}

/// `find_impl`, given `key`'s text as it lives for the whole program when it
/// does (`permanent`), so the answer may be remembered.
unsafe fn find_impl_keyed(key: &str, permanent: Option<&'static str>, val: *mut Value) -> Option<*mut Value> {
    let Some(stable) = permanent else {
        return unsafe { lookup_impl(key, val) };
    };
    let ty = unsafe { crate::dispatch_cache::type_id(val) };
    let found = crate::dispatch_cache::answer(crate::dispatch_cache::Question::Implementation, stable, ty, || {
        (unsafe { lookup_impl(key, val) }).map_or(0, |f| f as usize)
    });
    (found != 0).then_some(found as *mut Value)
}

unsafe fn lookup_impl(key: &str, val: *mut Value) -> Option<*mut Value> {
    if let Some(info) = unsafe { type_info(val) } {
        if let Some(found) = unsafe { info.implementation(key) } {
            return Some(found);
        }
    }
    // The chain before the lock: an object's chain reads the registry.
    let chain = unsafe { type_chain(val) };
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    let by_type = registry.get(key)?;
    chain.iter().find_map(|t| by_type.get(*t).map(|f| f.0))
}

/// The host interfaces a `deftype` or `reify` can implement, each with the
/// method the runtime calls on it (see `interfaces`).
const HOST_METHODS: &[(&str, &str)] = &[
    ("IDeref", "clojure.lang.IDeref/deref"),
    ("IPending", "clojure.lang.IPending/isRealized"),
    ("ILookup", LOOKUP),
    ("Counted", COUNT),
    ("Seqable", SEQ),
    ("Indexed", NTH),
    ("ISeq", FIRST),
];
const LOOKUP: &str = "clojure.lang.ILookup/valAt";
const COUNT: &str = "clojure.lang.Counted/count";
const SEQ: &str = "clojure.lang.Seqable/seq";
const NTH: &str = "clojure.lang.Indexed/nth";
const FIRST: &str = "clojure.lang.ISeq/first";
const MORE: &str = "clojure.lang.ISeq/more";

impl TypeInfo {
    /// This type's own implementation of `key`: its reify method, else the
    /// one registered for its name. Borrowed.
    unsafe fn implementation(&self, key: &str) -> Option<*mut Value> {
        unsafe { self.own_or_registered(key) }
    }

    /// `implementation` of a key that lives as long as the program (a host
    /// interface's method), remembered for this type.
    unsafe fn host_implementation(&self, key: &'static str) -> Option<*mut Value> {
        let found = crate::dispatch_cache::answer(
            crate::dispatch_cache::Question::Implementation,
            key,
            self as *const _ as usize,
            || unsafe { self.own_or_registered(key) }.map_or(0, |f| f as usize),
        );
        (found != 0).then_some(found as *mut Value)
    }

    unsafe fn own_or_registered(&self, key: &str) -> Option<*mut Value> {
        if let Some(methods) = unsafe { methods_of(self) } {
            let name = Value::string(key);
            let found = unsafe { (*methods).get_entry(name) };
            unsafe { clorus_release(name) };
            if found.is_some() {
                return found;
            }
        }
        registered(key, &self.name)
    }

    fn implements(&self, key: &'static str) -> bool {
        unsafe { self.host_implementation(key).is_some() }
    }

    /// The host interfaces this object type implements: those it has
    /// methods for, `Counted` with `Indexed` (which extends it), and `IFn`
    /// when instances are callable.
    unsafe fn interfaces(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> =
            HOST_METHODS.iter().filter(|(_, key)| self.implements(key)).map(|(name, _)| *name).collect();
        for class in &self.declared {
            if !out.contains(class) {
                out.push(class);
            }
        }
        if out.contains(&"Indexed") && !out.contains(&"Counted") {
            out.push("Counted");
        }
        if !self.invoke.is_null() {
            out.push("IFn");
        }
        out
    }

    /// Call this type's implementation of the host method `key` with `args`
    /// (the instance first).
    unsafe fn call(&self, key: &'static str, args: &[*mut Value]) -> Raises<*mut Value> {
        let method = unsafe { self.host_implementation(key) }.ok_or_else(|| {
crate::error::raise(crate::error::Kind::IllegalArgument, &format!("{} does not implement {key}", self.name))
        })?;
        unsafe { crate::function::call(method, args) }
    }
}

/// An object's type implements the interfaces it has methods for, by
/// calling them: `(get obj k)` is its `valAt`, `(count obj)` its `count`.
impl ValueType for TypeInfo {
    fn seqable(&self) -> Option<&dyn Seqable> {
        self.implements(SEQ).then_some(self as &dyn Seqable)
    }
    /// A type implementing `ISeq` (`first` and `more`) is walked as any
    /// seq is; its `next` is `more`'s seq, as Clojure's `ASeq` makes it.
    fn iseq(&self) -> Option<&dyn crate::interfaces::ISeq> {
        (self.implements(FIRST) && self.implements(MORE)).then_some(self as &dyn crate::interfaces::ISeq)
    }
    /// Declared `Sequential`, as Clojure's marker interface.
    fn sequential(&self) -> bool {
        self.declared.contains(&"Sequential")
    }
    fn counted(&self) -> Option<&dyn Counted> {
        self.implements(COUNT).then_some(self as &dyn Counted)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        self.implements(NTH).then_some(self as &dyn Indexed)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        self.implements(LOOKUP).then_some(self as &dyn ILookup)
    }
}

impl Seqable for TypeInfo {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        unsafe { self.call(SEQ, &[this]) }
    }
}

impl crate::interfaces::ISeq for TypeInfo {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        unsafe { self.call(FIRST, &[this]) }
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let more = unsafe { self.call(MORE, &[this]) }?;
        // `more` is never nil, as Clojure's contract says.
        if unsafe { crate::interfaces::is_nil(more) } {
            unsafe { clorus_release(more) };
            return Ok(crate::list::clorus_list_empty());
        }
        Ok(more)
    }
}

impl Counted for TypeInfo {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        let n = unsafe { self.call(COUNT, &[this]) }?;
        let count = if unsafe { crate::value::tag_of(n) } == ValueTag::Long { Ok(unsafe { crate::value::long_of(n) }) } else { Err(cast_error(n, "java.lang.Number")) };
        unsafe { clorus_release(n) };
        count
    }
}

impl Indexed for TypeInfo {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let i = Value::long(index);
        let item = unsafe { self.call(NTH, &[this, i]) };
        unsafe { clorus_release(i) };
        item.map(Some)
    }
    unsafe fn nth_or(&self, this: *mut Value, index: i64, not_found: *mut Value) -> Raises<*mut Value> {
        let i = Value::long(index);
        let item = unsafe { self.call(NTH, &[this, i, not_found]) };
        unsafe { clorus_release(i) };
        item
    }
}

impl ILookup for TypeInfo {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        (unsafe { self.call(LOOKUP, &[this, key]) }).map(Some)
    }
    unsafe fn val_at_or(&self, this: *mut Value, key: *mut Value, not_found: *mut Value) -> Raises<*mut Value> {
        unsafe { self.call(LOOKUP, &[this, key, not_found]) }
    }
}

/// Call `target`'s implementation of a host interface method (`key` such as
/// "clojure.lang.IDeref/deref", implemented by a deftype or reify), if it
/// has one: the runtime's deref and realized? consult these.
pub(crate) unsafe fn invoke_host(key: &str, target: *mut Value) -> Option<*mut Value> {
    let implementation = unsafe { find_impl(key, target) }?;
    Some(unsafe { crate::function::clorus_function_call(implementation, &target, 1) })
}

/// The items of `coll`, each owned.
pub(crate) unsafe fn items_of(coll: *mut Value) -> Vec<*mut Value> {
    let count = unsafe { crate::collections::clorus_count(coll) };
    (0..count).map(|i| crate::collections::clorus_nth(coll, i)).collect()
}

/// Register `implementation` (a function value) for `(protocol/method,
/// type)`, replacing any earlier one, as re-extending does in Clojure.
/// Borrows its arguments.
///
/// # Safety
///
/// `key`, `type_name` and `implementation` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_extend(
    key: *mut Value,
    type_name: *mut Value,
    implementation: *mut Value,
) -> *mut Value {
    register(key, type_name, implementation, false)
}

/// `clorus_protocol_extend` for a method the type defines itself (a
/// `defrecord`'s or `deftype`'s): one an implementation in a value's
/// metadata does not replace.
///
/// # Safety
///
/// `key`, `type_name` and `implementation` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_implement(
    key: *mut Value,
    type_name: *mut Value,
    implementation: *mut Value,
) -> *mut Value {
    register(key, type_name, implementation, true)
}

/// The methods types define themselves, by method key and type name.
fn defined_by_types() -> &'static RwLock<HashSet<(String, String)>> {
    static OWN: OnceLock<RwLock<HashSet<(String, String)>>> = OnceLock::new();
    OWN.get_or_init(Default::default)
}

fn register(key: *mut Value, type_name: *mut Value, implementation: *mut Value, own: bool) -> *mut Value {
    let (Some(key), Some(type_name)) = (unsafe { string_of(key) }, unsafe { string_of(type_name) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "protocol extend: method and type must be strings");
    };
    let mut owned = defined_by_types().write().unwrap_or_else(|e| e.into_inner());
    let entry = (key.to_string(), type_name.to_string());
    if own {
        owned.insert(entry);
    } else {
        owned.remove(&entry);
    }
    drop(owned);
    unsafe { clorus_retain(implementation) };
    let mut registry = registry().write().unwrap_or_else(|e| e.into_inner());
    let previous = registry
        .entry(key.to_string())
        .or_default()
        .insert(type_name.to_string(), Impl(implementation));
    drop(registry);
    crate::dispatch_cache::invalidate();
    // A call on another thread may still be running the implementation
    // this one replaces (found before the lock was released, or
    // remembered), so it is kept, never freed: replacing happens only
    // when a protocol is extended again, so what is kept is bounded by
    // the program's redefinitions.
    if let Some(previous) = previous {
        retire(previous.0);
    }
    Value::nil()
}

/// Keep `implementation` (a reference to which is passed in) for the rest
/// of the program.
fn retire(implementation: *mut Value) {
    static RETIRED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
    RETIRED.lock().unwrap_or_else(|e| e.into_inner()).push(implementation as usize);
}

/// Call protocol method `key` ("ns/Protocol/method") with `args` (the first
/// is the dispatch value), all borrowed: the implementation for that
/// value's type, remembered for the type.
unsafe fn invoke_with(key: *mut Value, args: &[*mut Value]) -> *mut Value {
    let Some(name) = (unsafe { string_of(key) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "protocol invoke: method key must be a string");
    };
    let Some(&instance) = args.first() else {
        return crate::error::raise(crate::error::Kind::Arity, &format!("Wrong number of args (0) passed to: {name}"));
    };
    match unsafe { find_impl_keyed(name, crate::dispatch_cache::permanent_text(key), instance) } {
        Some(implementation) => unsafe { crate::function::clorus_function_call(implementation, args.as_ptr(), args.len() as i32) },
        None => {
            let (protocol, method) = name.rsplit_once('/').unwrap_or(("", name));
            crate::error::raise(
                crate::error::Kind::IllegalArgument,
                &format!("no implementation of {method} (protocol {protocol}) for {}", crate::error::described(instance)),
            )
        }
    }
}

/// Protocol method `key` called with one to four arguments, passed as they
/// are (see `invoke_with`). Borrows its arguments.
///
/// # Safety
///
/// `key` and `a` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_invoke1(key: *mut Value, a: *mut Value) -> *mut Value {
    unsafe { invoke_with(key, &[a]) }
}
/// # Safety
///
/// `key`, `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_invoke2(key: *mut Value, a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { invoke_with(key, &[a, b]) }
}
/// # Safety
///
/// `key`, `a`, `b` and `c` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_invoke3(key: *mut Value, a: *mut Value, b: *mut Value, c: *mut Value) -> *mut Value {
    unsafe { invoke_with(key, &[a, b, c]) }
}
/// # Safety
///
/// `key`, `a`, `b`, `c` and `d` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_invoke4(key: *mut Value, a: *mut Value, b: *mut Value, c: *mut Value, d: *mut Value) -> *mut Value {
    unsafe { invoke_with(key, &[a, b, c, d]) }
}

/// Call protocol method `key` ("ns/Protocol/method") with the arguments in
/// `args` (a sequential collection); the first is the dispatch value.
/// Borrows its arguments.
///
/// # Safety
///
/// `key` and `args` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_invoke(key: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        let items = items_of(args);
        let result = invoke_with(key, &items);
        for item in items {
            clorus_release(item);
        }
        result
    }
}

/// The implementation of protocol method `key` ("ns/Protocol/method") that
/// `val`'s metadata gives under the method's symbol (`ns/method`), for a
/// protocol extended through metadata: owned; nil when it gives none, or
/// when `val`'s own type implements the method (a `deftype`'s, record's or
/// `reify`'s), which comes first, as Clojure's does. Borrows both.
///
/// # Safety
///
/// `key` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_by_metadata(key: *mut Value, val: *mut Value) -> *mut Value {
    let Some(name) = (unsafe { string_of(key) }) else { return Value::nil() };
    if let Some(info) = unsafe { type_info(val) } {
        let reified = unsafe { methods_of(info) }.is_some_and(|methods| unsafe { (*methods).get_entry(key) }.is_some());
        let own = defined_by_types().read().unwrap_or_else(|e| e.into_inner()).contains(&(name.to_string(), info.name.clone()));
        if reified || own {
            return Value::nil();
        }
    }
    let meta = unsafe { crate::var::clorus_meta(val) };
    if unsafe { crate::value::tag_of(meta) } == ValueTag::Nil {
        return meta;
    }
    let (ns, rest) = name.split_once('/').unwrap_or(("", name));
    let method = rest.rsplit('/').next().unwrap_or(rest);
    let symbol = Value::symbol(&format!("{ns}/{method}"));
    let found = unsafe { crate::collections::clorus_get(meta, symbol) };
    unsafe { clorus_release(symbol) };
    unsafe { clorus_release(meta) };
    found
}

/// Does `val` satisfy `protocol` (a protocol name): is any method of it
/// implemented for `val`'s type chain or by `val` itself?
///
/// # Safety
///
/// `protocol_value` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_satisfies(protocol_value: *mut Value, val: *mut Value) -> *mut Value {
    let Some(protocol) = (unsafe { string_of(protocol_value) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "satisfies?: expected a protocol");
    };
    if let Some(name) = unsafe { crate::dispatch_cache::permanent_text(protocol_value) } {
        let ty = unsafe { crate::dispatch_cache::type_id(val) };
        let found = crate::dispatch_cache::answer(crate::dispatch_cache::Question::Satisfies, name, ty, || {
            (unsafe { satisfies(name, val) }) as usize
        });
        return Value::boolean(found != 0);
    }
    Value::boolean(unsafe { satisfies(protocol, val) })
}

/// Whether `val` implements any method of `protocol`.
unsafe fn satisfies(protocol: &str, val: *mut Value) -> bool {
    {
        let prefix = format!("{protocol}/");
        if let Some(methods) = unsafe { own_methods(val) } {
            let own = unsafe { (*methods)
                .entries_iter() }
                .into_iter()
                .any(|(k, _)| unsafe { string_of(k) }.is_some_and(|k| k.starts_with(&prefix)));
            if own {
                return true;
            }
        }
        let chain = unsafe { type_chain(val) };
        let registry = registry().read().unwrap_or_else(|e| e.into_inner());
        registry
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .any(|(_, by_type)| chain.iter().any(|t| by_type.contains_key(*t)))
    }
}

/// Is `protocol` extended to the type named `type_name` (exactly)?
///
/// # Safety
///
/// `protocol` and `type_name` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_extends(protocol: *mut Value, type_name: *mut Value) -> *mut Value {
    let (Some(protocol), Some(type_name)) = (unsafe { string_of(protocol) }, unsafe { string_of(type_name) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "extends?: expected a protocol and a type");
    };
    let prefix = format!("{protocol}/");
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    let found = registry
        .iter()
        .any(|(key, by_type)| key.starts_with(&prefix) && by_type.contains_key(type_name));
    Value::boolean(found)
}

/// `(extenders protocol)`: the types `protocol` (a protocol name) is
/// extended to, as a seq of their class symbols (nil for nil), or nil.
///
/// # Safety
///
/// `protocol` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_protocol_extenders(protocol: *mut Value) -> *mut Value {
    let Some(protocol) = (unsafe { string_of(protocol) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "extenders: expected a protocol");
    };
    let prefix = format!("{protocol}/");
    let registry = registry().read().unwrap_or_else(|e| e.into_inner());
    let mut types: Vec<&str> = Vec::new();
    for (_, by_type) in registry.iter().filter(|(key, _)| key.starts_with(&prefix)) {
        for name in by_type.keys() {
            if !types.contains(&name.as_str()) {
                types.push(name);
            }
        }
    }
    let mut list = Value::nil();
    for name in types.into_iter().rev() {
        let item = if name == "nil" { Value::nil() } else { Value::symbol(name) };
        let next = unsafe { crate::list::clorus_list_cons(list, item) };
        unsafe { clorus_release(item) };
        unsafe { clorus_release(list) };
        list = next;
    }
    list
}

/// The type name of `val`, as a string: its record or type name, or its
/// Clojure class name without the package.
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_type_name(val: *mut Value) -> *mut Value {
    unsafe {
        if val.is_null() || crate::value::tag_of(val) == ValueTag::Nil {
            return Value::nil();
        }
        Value::string(type_chain(val)[0])
    }
}

/// Is `val` an instance of the type named `type_name` (a string), counting
/// the types it inherits from?
///
/// # Safety
///
/// `type_name_value` and `val` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_instance_of(type_name_value: *mut Value, val: *mut Value) -> *mut Value {
    // A class is its name, a symbol, or the name as a string.
    let class_name = if !type_name_value.is_null() && unsafe { crate::value::tag_of(type_name_value) } == ValueTag::Symbol {
        Some(unsafe { &*((*type_name_value).as_symbol() as *const str) })
    } else {
        unsafe { string_of(type_name_value) }
    };
    let Some(type_name) = class_name else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "instance?: expected a type");
    };
    if val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil {
        return Value::boolean(false);
    }
    let is = |val: *mut Value| unsafe { type_chain(val) }.contains(&type_name);
    match unsafe { crate::dispatch_cache::permanent_text(type_name_value) } {
        Some(name) => {
            let ty = unsafe { crate::dispatch_cache::type_id(val) };
            let found = crate::dispatch_cache::answer(crate::dispatch_cache::Question::InstanceOf, name, ty, || is(val) as usize);
            Value::boolean(found != 0)
        }
        _ => Value::boolean(is(val)),
    }
}

/// A new type, as an empty instance of it: `kind` is `:record`, `:type` or
/// `:reify`, `name` its qualified name, `fields` a vector of keywords,
/// `methods` (reify only) a map of method key to function, `invoke`
/// the function calling an instance runs, or nil, and `field_types` each
/// field's type (`:long`, `:double`, or nil for any value). Constructors merge field
/// values into it. Borrows its arguments.
///
/// # Safety
///
/// `kind`, `name`, `fields`, `methods`, `invoke`, `field_types` and `declared` are live
/// values, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_define_type(
    kind: *mut Value,
    name: *mut Value,
    fields: *mut Value,
    methods: *mut Value,
    invoke: *mut Value,
    field_types: *mut Value,
    declared: *mut Value,
) -> *mut Value {
    let kind_name = (!kind.is_null() && unsafe { crate::value::tag_of(kind) } == ValueTag::Keyword).then(|| unsafe { (*kind).as_keyword() });
    let kind = match kind_name {
        Some("record") => TypeKind::Record,
        Some("type") => TypeKind::Type,
        Some("reify") => TypeKind::Reify,
        _ => return crate::error::raise(crate::error::Kind::IllegalArgument, "define type: kind must be :record, :type or :reify"),
    };
    let Some(name) = (unsafe { string_of(name) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "define type: name must be a string");
    };
    let mut field_names = Vec::new();
    for field in unsafe { items_of(fields) } {
        if !field.is_null() && unsafe { crate::value::tag_of(field) } == ValueTag::Keyword {
            field_names.push(unsafe { (*field).as_keyword() }.to_string());
        }
        unsafe { clorus_release(field) };
    }
    let owned = |val: *mut Value| {
        if val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil {
            std::ptr::null_mut()
        } else {
            unsafe { clorus_retain(val) };
            val
        }
    };
    let mut hints = Vec::new();
    for hint in unsafe { items_of(field_types) } {
        hints.push((!hint.is_null() && unsafe { crate::value::tag_of(hint) } == ValueTag::Keyword).then(|| unsafe { (*hint).as_keyword() }.to_string()));
        unsafe { clorus_release(hint) };
    }
    let mut types = Vec::new();
    for hint in hints {
        types.push(match hint.as_deref() {
            Some("long") => FieldType::Long,
            Some("double") => FieldType::Double,
            None => FieldType::Object,
            Some(other) => return crate::error::raise(crate::error::Kind::IllegalArgument, &format!("define type: unknown field type :{other}")),
        });
    }
    types.resize(field_names.len(), FieldType::Object);
    // The classes among the names it was declared with, host ones and
    // those definterface defined (the others are protocols).
    let mut classes = Vec::new();
    for name in unsafe { items_of(declared) } {
        let class = unsafe { string_of(name) }.and_then(|name| match clorus_syntax::classes::find(name) {
            Some(class) => Some(class.name),
            None => crate::classes::is_defined_interface(name).then(|| interned(name.to_string())),
        });
        if let Some(class) = class.filter(|class| !classes.contains(class)) {
            classes.push(class);
        }
        unsafe { clorus_release(name) };
    }
    let info = TypeInfo {
        field_keys: Default::default(),
        declared: classes,
        name: name.to_string(),
        kind,
        fields: field_names,
        field_types: types,
        methods: owned(methods),
        invoke: owned(invoke),
    };
    let info = Arc::new(info);
    if kind == TypeKind::Record {
        crate::record::keep_type(&info);
    }
    let map = ClorusHashMap::empty_typed(Some(info));
    let prototype = Value::from_ptr(ValueTag::HashMap, map as *mut u8);
    // A record or type is a class, which lives as long as the program: so
    // compiled code can read the var holding it without retaining it (see
    // `clorus_record_double`). A reify's is made where it is evaluated.
    if kind != TypeKind::Reify {
        unsafe { crate::value::make_permanent(prototype) };
    }
    // As a class, for class?, supers and bases: its direct parents are
    // what it implements.
    let mut bases = vec!["Object"];
    match kind {
        TypeKind::Record => bases.extend(["IRecord", "IPersistentMap", "Map"]),
        _ => bases.extend(unsafe { type_info(prototype).expect("a type").interfaces() }),
    }
    crate::classes::define(&unsafe { type_chain(prototype) }, bases);
    prototype
}

/// An instance of the type `prototype` (from `clorus_define_type`): each
/// declared field from `fields` (nil when absent), then `fields`' other
/// entries. Borrows its arguments.
///
/// # Safety
///
/// `prototype` and `fields` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_instance(prototype: *mut Value, fields: *mut Value) -> *mut Value {
    let Some(info) = (unsafe { type_info(prototype) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "new instance: not a type");
    };
    let proto_map = unsafe { (*prototype).as_ptr() } as *mut ClorusHashMap;
    let source = (!fields.is_null() && unsafe { crate::value::tag_of(fields) } == ValueTag::HashMap)
        .then(|| unsafe { (*fields).as_ptr() } as *mut ClorusHashMap);
    // The declared fields in order (nil when absent), then the rest.
    let mut entries: Vec<(*mut Value, *mut Value)> = Vec::new();
    for (index, field) in info.fields.iter().enumerate() {
        let key = Value::keyword(field);
        let val = source.and_then(|m| unsafe { (*m).get_entry(key) }).unwrap_or(std::ptr::null_mut());
        // A primitive field takes a number of its type as it is, as
        // Clojure's constructor casts it (the positional constructor's
        // hinted parameters have converted its arguments already).
        let class = match info.field_types.get(index) {
            Some(FieldType::Double) if !unsafe { is_tag(val, ValueTag::Double) } => Some("java.lang.Double"),
            Some(FieldType::Long) if !unsafe { is_tag(val, ValueTag::Long) } => Some("java.lang.Long"),
            _ => None,
        };
        if let Some(class) = class {
            unsafe { clorus_release(key) };
            for (key, val) in entries {
                unsafe { clorus_release(key) };
                unsafe { clorus_release(val) };
            }
            return cast_error(if val.is_null() { Value::nil() } else { val }, class);
        }
        entries.push((key, if val.is_null() { Value::nil() } else { unsafe { crate::value::clorus_retain(val) }; val }));
    }
    if let Some(source) = source {
        for (key, val) in unsafe { (*source).entries_iter() } {
            let declared = unsafe { crate::value::tag_of(key) } == ValueTag::Keyword && info.fields.iter().any(|f| f == unsafe { (*key).as_keyword() });
            if !declared {
                unsafe { crate::value::clorus_retain(key) };
                unsafe { crate::value::clorus_retain(val) };
                entries.push((key, val));
            }
        }
    }
    unsafe { (*proto_map).retain() };
    let mut map = Ok(proto_map);
    for &(key, val) in &entries {
        if let Ok(current) = map {
            map = unsafe { ClorusHashMap::assoc(current, key, val) };
            unsafe { crate::map::release_map(current) };
        }
    }
    for (key, val) in entries {
        unsafe { clorus_release(key) };
        unsafe { clorus_release(val) };
    }
    match map {
        Ok(map) => Value::from_ptr(ValueTag::HashMap, map as *mut u8),
        Err(e) => e,
    }
}

/// `(->R a b ...)`: a new instance of the record or type whose prototype
/// is `values[0]`, its fields `values[1..]` in declared order (borrowed).
/// Built directly: the type's field keywords, interned once, and the values
/// as they are, without the map `clorus_new_instance` takes. A primitive
/// field refuses a value of another type with the error Clojure's
/// constructor gives; `->R`'s hinted parameters have converted what they
/// can.
///
/// # Safety
///
/// `values` points to `count` live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_record(values: *const *mut Value, count: u32) -> *mut Value {
    let values = if values.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(values, count as usize) } };
    let Some((&prototype, fields)) = values.split_first() else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "new instance: not a type");
    };
    let Some(info) = (unsafe { type_info(prototype) }) else {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "new instance: not a type");
    };
    // A record, in its own layout: its type is kept for the program's life.
    if info.kind == TypeKind::Record && fields.len() == info.fields.len() {
        return unsafe { crate::record::build(info, fields) };
    }
    if fields.len() != info.fields.len() || fields.len() > crate::map::ARRAY_MAP_LIMIT {
        // A type of more fields than an array map holds is a hashed map:
        // built as `map->R` builds one.
        let keys = info.field_keywords();
        let mut entries = Vec::with_capacity(fields.len() * 2);
        for (&key, &val) in keys.iter().zip(fields) {
            entries.push(key as *mut Value);
            entries.push(val);
        }
        let map = unsafe { crate::collections::clorus_map_of(entries.as_ptr(), fields.len() as u32) };
        if unsafe { crate::value::clorus_is_exception(map) } {
            return map;
        }
        let instance = unsafe { clorus_new_instance(prototype, map) };
        unsafe { clorus_release(map) };
        return instance;
    }
    for (index, &val) in fields.iter().enumerate() {
        let class = match info.field_types.get(index) {
            Some(FieldType::Double) if !unsafe { is_tag(val, ValueTag::Double) } => "java.lang.Double",
            Some(FieldType::Long) if !unsafe { is_tag(val, ValueTag::Long) } => "java.lang.Long",
            _ => continue,
        };
        return cast_error(if val.is_null() { Value::nil() } else { val }, class);
    }
    let entries = info
        .field_keywords()
        .iter()
        .zip(fields)
        .map(|(&key, &val)| {
            let key = key as *mut Value;
            unsafe { crate::value::clorus_retain(key) };
            let val = if val.is_null() {
                Value::nil()
            } else {
                unsafe { crate::value::clorus_retain(val) };
                val
            };
            (key, val)
        })
        .collect();
    let proto_map = unsafe { (*prototype).as_ptr() } as *mut ClorusHashMap;
    let map = ClorusHashMap::array_map(entries, unsafe { (*proto_map).type_info() }.cloned());
    Value::from_ptr(ValueTag::HashMap, map as *mut u8)
}

/// The field at `index` of `val`, when `val` is an instance of the record
/// or type whose prototype the var `var` holds (both borrowed): borrowed,
/// or as its raw bits for a record in its own layout.
enum Field {
    Value(*mut Value),
    Bits(u64),
}

unsafe fn record_field(val: *mut Value, var: *mut Value, index: u32) -> Option<Field> {
    let info = unsafe { type_info(val) }?;
    let same = unsafe { crate::var::with_root(var, |prototype| type_info(prototype).is_some_and(|t| std::ptr::eq(info, t))) };
    if !same {
        return None;
    }
    if unsafe { crate::record::is_record(val) } {
        return unsafe { crate::record::of(val) }.bits(index as usize).map(Field::Bits);
    }
    let map = unsafe { &*((*val).as_ptr() as *const ClorusHashMap) };
    let key = *info.field_keywords().get(index as usize)? as *mut Value;
    // A record's map keeps its fields first, in order, until it is too
    // big for an array map.
    map.entry_at(index as usize, key).or_else(|| map.lookup(key).ok().flatten()).map(Field::Value)
}

/// The `^double` field at `index` of `val`, stored in `out`, when `val` is
/// an instance of the type whose prototype the var `var` holds: 1 then, else 0
/// (and the caller raises `clorus_record_cast_error`). Compiled code reads
/// a field of a value it knows the type of this way (see the compiler's
/// `records`). Borrows its arguments.
///
/// # Safety
///
/// `val` and `var` are live values, borrowed: see the [calling
/// convention](crate#calling-convention); `out` is valid for a write.
#[no_mangle]
pub unsafe extern "C" fn clorus_record_double(val: *mut Value, var: *mut Value, index: u32, out: *mut f64) -> i32 {
    match unsafe { record_field(val, var, index) } {
        Some(Field::Bits(bits)) if unsafe { type_info(val) }.and_then(|t| t.field_types.get(index as usize)) == Some(&FieldType::Double) => {
            unsafe { *out = f64::from_bits(bits) };
            1
        }
        Some(Field::Value(field)) if unsafe { is_tag(field, ValueTag::Double) } => {
            unsafe { *out = (*field).as_double() };
            1
        }
        _ => 0,
    }
}

/// The `^long` field at `index` of `val`, as `clorus_record_double`.
///
/// # Safety
///
/// As `clorus_record_double`.
#[no_mangle]
pub unsafe extern "C" fn clorus_record_long(val: *mut Value, var: *mut Value, index: u32, out: *mut i64) -> i32 {
    match unsafe { record_field(val, var, index) } {
        Some(Field::Bits(bits)) if unsafe { type_info(val) }.and_then(|t| t.field_types.get(index as usize)) == Some(&FieldType::Long) => {
            unsafe { *out = bits as i64 };
            1
        }
        Some(Field::Value(field)) if unsafe { is_tag(field, ValueTag::Long) } => {
            unsafe { *out = crate::value::long_of(field) };
            1
        }
        _ => 0,
    }
}

/// The error for `val`, read as an instance of the type whose prototype the
/// var `var` holds when it is not one: Clojure's for a wrong type hint.
///
/// # Safety
///
/// `val` and `var` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_record_cast_error(val: *mut Value, var: *mut Value) -> *mut Value {
    let name = unsafe { crate::var::with_root(var, |prototype| type_info(prototype).map(|info| info.name.clone())) };
    cast_error(if val.is_null() { Value::nil() } else { val }, name.as_deref().unwrap_or("a record"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_type_chains() {
        let n = Value::long(1);
        unsafe { assert_eq!(type_chain(n)[..2], ["Long", "Number"]); }
        unsafe { clorus_release(n) };
        unsafe { assert_eq!(type_chain(std::ptr::null_mut()), vec!["nil"]); }
        // Clojure's interfaces of a vector, the class first, Object
        // last.
        let v = crate::vector::clorus_vector_empty();
        let mut chain = unsafe { type_chain(v) }.into_owned();
        assert_eq!((chain[0], chain[chain.len() - 1]), ("PersistentVector", "Object"));
        chain.sort();
        let mut was = vec![
            "PersistentVector", "IPersistentVector", "Sequential", "Associative", "Indexed", "Reversible",
            "Counted", "ILookup", "IFn", "IPersistentCollection", "Seqable", "Collection", "List", "Object",
            "IEditableCollection", "IReduce", "IReduceInit", "IMeta", "IObj",
        ];
        was.sort();
        assert_eq!(chain, was);
        unsafe { clorus_release(v) };
    }

}
