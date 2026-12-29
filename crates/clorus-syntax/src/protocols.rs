//! Protocols, records and types, lowered to plain forms before code
//! generation (as `destructure` does for patterns).
//!
//! - `(defprotocol P (m [this x]))` defines `P` as a value and `m` as an
//!   ordinary function that dispatches through the runtime:
//!   `(def P {:__protocol__ "P"})`
//!   `(defn m [a0 a1] (__clorus_protocol_invoke2 "P/m" a0 a1))`, its
//!   arguments passed as they are (in a vector past four).
//! - Every implementation -- `extend-type`, `extend-protocol`, the inline
//!   methods of `defrecord`/`deftype` -- is an ordinary `fn` registered for
//!   a type: `(__clorus_protocol_extend "P/m" "Type" (fn [this x] ...))`.
//!   Inline methods see the type's fields as locals.
//! - `(reify P (m [this] ...))` is an instance of a new type whose methods
//!   are its own closures.
//! - `defrecord`/`deftype` define the type (its name, as a symbol, for
//!   `instance?` and `class`) and its constructors; see `define_type`.
//!   `(T. a b)` is `(->T a b)` and `(.-f x)` is `(get x :f)`.

use crate::pos::Pos;
use crate::ast::{primitive_hint, Expr, FunctionArity, Hints, Pattern, ProtocolMethod, ProtocolMethodImpl};
use crate::destructure::{pattern_from_form, pattern_names};

/// Key under which a protocol value keeps its name.
pub const PROTOCOL_KEY: &str = "__protocol__";
/// Local holding an inline method's receiver, so fields can be read from it
/// whatever the receiver parameter's pattern is.
const RECEIVER: &str = "__clorus_receiver";

fn call(func: &str, args: Vec<Expr>) -> Expr {
    Expr::Call { func: func.to_string(), args, pos: Pos::NONE }
}

/// The compile-time primitives naming the namespace being compiled:
/// `(__clorus_ns_qualified "x")` is the string `"<ns>/x"`, and
/// `(__clorus_ns_class_prefix)` the namespace as Clojure spells it in class
/// names (see `munge`).
pub const NS_QUALIFIED: &str = "__clorus_ns_qualified";
pub const NS_CLASS_PREFIX: &str = "__clorus_ns_class_prefix";

/// Clojure's host interfaces a type can implement, which the runtime
/// consults: deref calls IDeref's `deref`, realized? IPending's
/// `isRealized`, get ILookup's `valAt`, count Counted's `count`, seq
/// Seqable's `seq`, nth Indexed's `nth` and apply IFn's `applyTo`. Their
/// methods are keyed by the interface's class name, not a protocol var.
const HOST_INTERFACES: &[&str] = &[
    "IDeref",
    "IPending",
    "ILookup",
    "Counted",
    "Seqable",
    "Indexed",
    "IFn",
    "IReduceInit",
    "IReduce",
    "ISeq",
    "IPersistentCollection",
];

/// The methods of each host interface, for `proxy`, whose methods are not
/// grouped by interface: each goes to the interface that has it.
fn host_interface_has(interface: &str, method: &str) -> bool {
    matches!(
        (interface, method),
        ("IDeref", "deref")
            | ("IPending", "isRealized")
            | ("ILookup", "valAt")
            | ("Counted", "count")
            | ("Seqable", "seq")
            | ("Indexed", "nth")
            | ("IFn", "invoke" | "applyTo")
            | ("IReduceInit" | "IReduce", "reduce")
            | ("ISeq", "first" | "next" | "more" | "cons")
            | ("IPersistentCollection", "count" | "cons" | "empty" | "equiv")
    )
}

/// The interfaces an interface extends, nearest first, as Clojure's do:
/// a method written under `ISeq` may be one `ISeq` inherits.
fn host_supers(interface: &str) -> &'static [&'static str] {
    match interface {
        "ISeq" => &["IPersistentCollection", "Seqable", "Counted"],
        "IPersistentCollection" => &["Seqable", "Counted"],
        "Indexed" => &["Counted"],
        "IReduce" => &["IReduceInit"],
        _ => &[],
    }
}

/// The host interface that declares `method` among `interface` and the
/// ones it extends: `seq` under `ISeq` is `Seqable`'s, `count` there is
/// `Counted`'s, so the runtime finds each where it looks for it.
fn declaring_interface<'a>(interface: &'a str, method: &str) -> &'a str {
    if host_interface_has(interface, method) {
        // `count` is Counted's, which the runtime consults for any count.
        if method == "count" {
            return "Counted";
        }
        return interface;
    }
    host_supers(interface).iter().copied().find(|i| host_interface_has(i, method)).unwrap_or(interface)
}

/// The names a type was declared with, for the runtime to record the host
/// classes among them (`instance?` of a declared interface is true).
/// Each by the name its class has at run time (a type's or interface's
/// qualified one, a host class's simple one), as instance? compares; a
/// protocol by its name.
fn declared_names(protocols: &[(String, Vec<ProtocolMethodImpl>)]) -> Expr {
    Expr::Vector(protocols.iter().map(|(name, _)| Expr::String(class_name(name).unwrap_or_else(|| name.clone()))).collect())
}

/// Packages whose classes Clojure code names without the package, as
/// `java.lang` is imported into every namespace: Clorus names these
/// classes by their simple names (`String`, `Counted`).
const HOST_PACKAGES: &[&str] = &["java.", "javax.", "clojure.lang."];

/// The name the class `symbol` names has at run time, resolved in the
/// current namespace as Clojure resolves class names (see
/// `classes::resolve`): a host class's simple name (`java.lang.String`
/// -> `String`, an imported `File` -> `File`), and a record's or type's
/// qualified name (`my_ns.Point`, or an imported `Point`). None for a
/// symbol that names no class there.
pub fn class_name(symbol: &str) -> Option<String> {
    match crate::classes::resolve(symbol) {
        Some(crate::classes::Resolved::Host(class)) => Some(class.name.to_string()),
        Some(crate::classes::Resolved::Type(qualified)) => Some(qualified),
        None => host_class_name(symbol),
    }
}

/// The run-time name of the host class `symbol` names: one the class
/// table has, or one in a host package the table does not have
/// (`java.util.concurrent.TimeUnit` -> `TimeUnit`). None for a record's
/// or type's name, or a symbol that names no class.
pub fn host_class_name(symbol: &str) -> Option<String> {
    match crate::classes::resolve(symbol) {
        Some(crate::classes::Resolved::Host(class)) => Some(class.name.to_string()),
        Some(crate::classes::Resolved::Type(_)) => None,
        None if is_dotted_class(symbol) && HOST_PACKAGES.iter().any(|package| symbol.starts_with(package)) => {
            symbol.rsplit_once('.').map(|(_, simple)| simple.to_string())
        }
        None => None,
    }
}

/// The error for a class name a namespace has not imported, when it names
/// a class the table has: how to import it.
pub fn not_imported(symbol: &str) -> Option<String> {
    let class = crate::classes::unimported(symbol)?;
    Some(format!(
        "Unable to resolve class: {symbol}; {}.{symbol} is a class: (:import [{} {symbol}]) in the ns form imports it",
        class.package, class.package
    ))
}

/// Whether `symbol` has a class name's shape: dotted, not qualified.
fn is_dotted_class(symbol: &str) -> bool {
    !symbol.contains('/') && symbol.contains('.') && !symbol.starts_with('.') && !symbol.ends_with('.')
}

/// The value of a static field of a `java.lang` class that Clojure code
/// reads, as an expression: `Long/MAX_VALUE`, `Double/NaN`, `Math/PI`,
/// and a primitive class `Long/TYPE` (the symbol `long`, the element type
/// `make-array` and `into-array` take). `None` for any other symbol.
pub fn host_static_field(symbol: &str) -> Option<Expr> {
    let (class, field) = symbol.split_once('/')?;
    let primitive = |name: &str| Some(Expr::Quote { expr: Box::new(Expr::Symbol(name.to_string())) });
    // Clojure 1.12's array classes: `String/1`, `long/2`, the element class
    // and the dimensions, named as the runtime names array classes.
    if !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()) {
        const PRIMITIVES: &[&str] = &["boolean", "byte", "char", "short", "int", "long", "float", "double"];
        let element = if PRIMITIVES.contains(&class) { Some(class) } else { crate::classes::find(class).map(|c| c.name) };
        return element.map(|element| Expr::Quote { expr: Box::new(Expr::Symbol(format!("{element}/{field}"))) });
    }
    let class = class.strip_prefix("java.lang.").unwrap_or(class);
    match (class, field) {
        ("Long", "TYPE") => primitive("long"),
        ("Integer", "TYPE") => primitive("int"),
        ("Short", "TYPE") => primitive("short"),
        ("Byte", "TYPE") => primitive("byte"),
        ("Double", "TYPE") => primitive("double"),
        ("Float", "TYPE") => primitive("float"),
        ("Character", "TYPE") => primitive("char"),
        ("Boolean", "TYPE") => primitive("boolean"),
        ("Long", "MAX_VALUE") => Some(Expr::Long(i64::MAX)),
        ("Long", "MIN_VALUE") => Some(Expr::Long(i64::MIN)),
        ("Integer", "MAX_VALUE") => Some(Expr::Long(i32::MAX as i64)),
        ("Integer", "MIN_VALUE") => Some(Expr::Long(i32::MIN as i64)),
        ("Short", "MAX_VALUE") => Some(Expr::Long(i16::MAX as i64)),
        ("Short", "MIN_VALUE") => Some(Expr::Long(i16::MIN as i64)),
        ("Byte", "MAX_VALUE") => Some(Expr::Long(i8::MAX as i64)),
        ("Byte", "MIN_VALUE") => Some(Expr::Long(i8::MIN as i64)),
        ("Character", "MAX_VALUE") => Some(Expr::Char('\u{ffff}')),
        ("Character", "MIN_VALUE") => Some(Expr::Char('\0')),
        ("Double", "MAX_VALUE") => Some(Expr::Double(f64::MAX)),
        // Java's MIN_VALUE is the smallest positive value.
        ("Double", "MIN_VALUE") => Some(Expr::Double(f64::from_bits(1))),
        ("Double", "POSITIVE_INFINITY") | ("Float", "POSITIVE_INFINITY") => Some(Expr::Double(f64::INFINITY)),
        ("Double", "NEGATIVE_INFINITY") | ("Float", "NEGATIVE_INFINITY") => Some(Expr::Double(f64::NEG_INFINITY)),
        ("Double", "NaN") | ("Float", "NaN") => Some(Expr::Double(f64::NAN)),
        ("Float", "MAX_VALUE") => Some(Expr::Double(f32::MAX as f64)),
        ("Float", "MIN_VALUE") => Some(Expr::Double(f32::from_bits(1) as f64)),
        ("Math", "PI") => Some(Expr::Double(std::f64::consts::PI)),
        ("Math", "E") => Some(Expr::Double(std::f64::consts::E)),
        _ => None,
    }
}

/// The classes whose static members Clojure code uses (`Math/floor`,
/// `Character/isDigit`, `Integer/parseInt`, `RoundingMode/HALF_UP`).
const STATIC_CLASSES: &[&str] = &[
    "Math", "StrictMath", "Character", "Integer", "Long", "Double", "Boolean", "String", "System", "Thread",
    "BigDecimal", "MathContext", "RoundingMode", "MapEntry", "Var",
];

/// The namespace whose vars stand for the static members and constructors
/// of the JVM's classes Clojure code uses (stdlib/clorus/compat/jvm.clrs),
/// loaded at startup after core: Clorus gives their behavior without a
/// JVM. Programs never name it; `(Math/floor x)` compiles to a call of it.
pub const JVM_COMPAT_NAMESPACE: &str = "clorus.compat.jvm";

/// The prefix of its constructors' names: `new-File` is `(File. ...)`.
const CONSTRUCTOR_PREFIX: &str = "new-";

/// The var a static member of a host class stands for: Clorus has no
/// classes, so `(Math/floor x)` calls `clorus.compat.jvm/Math-floor`, and
/// `RoundingMode/HALF_UP` is the value of `clorus.compat.jvm/RoundingMode-HALF_UP`.
/// `clorus.compat.jvm` defines one for each member Clorus has (and using one
/// it lacks is an error naming the member). The class is named as the namespace imports it (`java.lang`'s
/// always, any by its full name); `StrictMath` is `Math`. `None` for any
/// other symbol.
pub fn host_static_method(symbol: &str) -> Option<String> {
    let (class, method) = symbol.split_once('/')?;
    let class = match class.strip_prefix("java.lang.").unwrap_or(class) {
        lang if STATIC_CLASSES.contains(&lang) && crate::classes::find(lang).is_none_or(|c| c.package == "java.lang") => {
            lang.to_string()
        }
        other => host_class_name(other)?,
    };
    let class = class.as_str();
    if !STATIC_CLASSES.contains(&class) || method.is_empty() || method.contains('/') {
        return None;
    }
    if host_static_field(symbol).is_some() {
        return None;
    }
    let class = if class == "StrictMath" { "Math" } else { class };
    Some(format!("{JVM_COMPAT_NAMESPACE}/{class}-{method}"))
}

/// The var of `clorus.compat.jvm` a constructor call `(Class. ...)` of a host
/// class calls: `clorus.compat.jvm/new-File`.
pub fn host_constructor(class: &str) -> String {
    format!("{JVM_COMPAT_NAMESPACE}/{CONSTRUCTOR_PREFIX}{class}")
}

/// The class whose constructor a name made by `host_constructor` stands
/// for (`clorus.compat.jvm/new-File` -> `File`), for errors naming what the
/// program wrote.
pub fn constructor_class(name: &str) -> Option<&str> {
    name.strip_prefix(JVM_COMPAT_NAMESPACE)?.strip_prefix('/')?.strip_prefix(CONSTRUCTOR_PREFIX)
}

/// The `Class/member` a name made by `host_static_method` stands for
/// (`clorus.compat.jvm/Math-floor` -> `Math/floor`), for errors naming what the
/// program wrote.
pub fn static_member_named(name: &str) -> Option<String> {
    let rest = name.strip_prefix(JVM_COMPAT_NAMESPACE)?.strip_prefix('/')?;
    let (class, member) = rest.split_once('-')?;
    (STATIC_CLASSES.contains(&class) && !member.is_empty()).then(|| format!("{class}/{member}"))
}

fn host_interface(protocol: &str) -> Option<&str> {
    let short = class_name(protocol).unwrap_or_else(|| protocol.to_string());
    HOST_INTERFACES.iter().copied().find(|name| *name == short)
}

/// The key implementations of `method` are registered under:
/// `"<protocol's ns>/<protocol>/<method>"`, from the protocol value named
/// by `protocol` as written (`Shape`, `geo/Shape`).
fn method_key(protocol: &str, method: &str) -> Expr {
    if let Some(interface) = host_interface(protocol) {
        return Expr::String(format!("clojure.lang.{}/{method}", declaring_interface(interface, method)));
    }
    call(
        "str",
        vec![
            call("get", vec![Expr::Symbol(protocol.to_string()), Expr::Keyword(PROTOCOL_KEY.to_string())]),
            Expr::String(format!("/{method}")),
        ],
    )
}

/// A record or type factory's metadata: the text of its parameter lists
/// (see `ARGLISTS_TEXT`), and its docstring.
fn factory_metadata(arglists: &str, doc: &str) -> Vec<(Expr, Expr)> {
    vec![
        (Expr::Keyword(crate::ast::ARGLISTS_TEXT.to_string()), Expr::String(arglists.to_string())),
        (Expr::Keyword("doc".to_string()), Expr::String(doc.to_string())),
    ]
}

/// `(defprotocol P (m [this x]) ...)`: `P` is a value naming the protocol
/// by its namespace (`{:__protocol__ "geo/P"}`), so protocols of the same
/// name in different namespaces stay distinct; its docstring is the var's
/// `:doc`.
pub fn defprotocol(name: &str, doc: Option<&str>, methods: &[ProtocolMethod], via_metadata: bool) -> Expr {
    let mut forms = vec![Expr::Def {
        name: name.to_string(),
        value: Some(Box::new(Expr::Map(vec![(
            Expr::Keyword(PROTOCOL_KEY.to_string()),
            call(NS_QUALIFIED, vec![Expr::String(name.to_string())]),
        )]))),
        metadata: doc.map(|doc| vec![(Expr::Keyword("doc".to_string()), Expr::String(doc.to_string()))]),
    }];
    for method in methods {
        // One arity per declared signature, each dispatching on its first
        // argument. Fresh parameter names: the declared ones may repeat
        // (`[_ _]`).
        let key = call(NS_QUALIFIED, vec![Expr::String(format!("{name}/{}", method.name))]);
        let mut arities: Vec<FunctionArity> = method
            .arities
            .iter()
            .map(|&count| {
                let params: Vec<String> = (0..count).map(|i| format!("__clorus_arg{i}")).collect();
                FunctionArity {
                    params: params.iter().cloned().map(Pattern::Symbol).collect(),
                    rest_param: None,
                    // The key is a constant: the method is defined in the
                    // protocol's namespace. Up to four arguments are passed
                    // as they are; more, in a vector.
                    body: Box::new({
                        let args: Vec<Expr> = params.iter().cloned().map(Expr::Symbol).collect();
                        let dispatched = match params.len() {
                            n @ 1..=4 => call(&format!("__clorus_protocol_invoke{n}"), std::iter::once(key.clone()).chain(args.clone()).collect()),
                            _ => call("__clorus_protocol_invoke", vec![key.clone(), Expr::Vector(args.clone())]),
                        };
                        if via_metadata {
                            by_metadata(&key, args, dispatched)
                        } else {
                            dispatched
                        }
                    }),
                    hints: Default::default(),
                }
            })
            .collect();
        // Its var's metadata: what its name carries (its parameter lists,
        // as the expander gives them), and its docstring.
        let mut metadata = method.metadata.clone();
        if let Some(doc) = &method.docstring {
            metadata.push((Expr::Keyword("doc".to_string()), Expr::String(doc.clone())));
        }
        let metadata = (!metadata.is_empty()).then_some(metadata);
        forms.push(if arities.len() == 1 {
            let arity = arities.pop().expect("one arity");
            Expr::Defn {
                name: method.name.clone(),
                params: arity.params,
                rest_param: None,
                body: arity.body,
                metadata,
                hints: Default::default(),
            }
        } else {
            Expr::DefnMulti { name: method.name.clone(), arities, metadata }
        });
    }
    Expr::Do { exprs: forms }
}

/// A method's body for a protocol extended through metadata: the
/// implementation the dispatch value's metadata gives (see
/// `clorus_protocol_by_metadata`), else the `dispatched` call.
fn by_metadata(key: &Expr, args: Vec<Expr>, dispatched: Expr) -> Expr {
    const FOUND: &str = "__clorus_by_metadata";
    Expr::Let {
        bindings: vec![(Pattern::Symbol(FOUND.to_string()), Box::new(call("__clorus_protocol_by_metadata", vec![key.clone(), args[0].clone()])))],
        body: Box::new(Expr::If {
            condition: Box::new(Expr::Symbol(FOUND.to_string())),
            then_branch: Box::new(call(FOUND, args)),
            else_branch: Box::new(dispatched),
        }),
    }
}

/// The runtime's field read: a record's or type's field, by keyword.
const FIELD: &str = "__clorus_field";
/// `(__clorus_new_record prototype field-values...)`: an instance built
/// from its fields in declared order (see `clorus_new_record`).
pub const NEW_RECORD: &str = "__clorus_new_record";

/// A record's or type's fields, with their type hints, in order.
#[derive(Clone, Copy)]
pub struct Fields<'a> {
    pub names: &'a [String],
    pub hints: &'a [Option<String>],
}

impl Fields<'_> {
    /// The primitive field `index` is (`long` or `double`), if it is one.
    fn primitive(&self, index: usize) -> Option<&'static str> {
        self.hints.get(index).and_then(Option::as_deref).and_then(primitive_hint)
    }
}

/// An implementation as a function value. With `fields`, the method is
/// an inline method of a record or type: its fields are locals, a
/// primitive field (`^double x`) a primitive local.
fn method_fn(method: &ProtocolMethodImpl, fields: Option<Fields>) -> Expr {
    let (Some(fields), Some(receiver)) = (fields, method.params.first()) else {
        return Expr::Fn {
            params: method.params.clone(),
            rest_param: None,
            body: method.body.clone(),
            hints: Default::default(),
        };
    };
    let shadowed: Vec<String> = method.params.iter().flat_map(pattern_names).collect();
    let mut bindings = vec![(receiver.clone(), Box::new(Expr::Symbol(RECEIVER.to_string())))];
    for (index, field) in fields.names.iter().enumerate().filter(|(_, f)| !shadowed.contains(f)) {
        let read = call(FIELD, vec![Expr::Symbol(RECEIVER.to_string()), Expr::Keyword(field.clone())]);
        // The field holds a number of its type: unboxing it makes the
        // local primitive.
        let read = match fields.primitive(index) {
            Some(primitive) => call(primitive, vec![read]),
            None => read,
        };
        bindings.push((Pattern::Symbol(field.clone()), Box::new(read)));
    }
    let mut params = vec![Pattern::Symbol(RECEIVER.to_string())];
    params.extend(method.params[1..].iter().cloned());
    Expr::Fn {
        params,
        rest_param: None,
        body: Box::new(Expr::Let { bindings, body: method.body.clone() }),
        hints: Default::default(),
    }
}

/// Whether a type definition is a `defrecord` (a map with a type) or a
/// `deftype` (an object with fields).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Record,
    Type,
}

/// The global holding a type's empty instance, from which constructors
/// build instances.
fn prototype_name(name: &str) -> String {
    format!("__clorus_type_{name}")
}

/// `"<current namespace>.<suffix>"`, as Clojure names a class: the
/// namespace munged (see `munge`).
fn qualified(suffix: &str) -> Expr {
    call("str", vec![call(NS_CLASS_PREFIX, vec![]), Expr::String(format!(".{}", munge(suffix)))])
}

/// A name as Clojure spells it in a class name: `my-ns.core?` ->
/// `my_ns.core_QMARK_` (clojure.lang.Compiler/CHAR_MAP).
pub fn munge(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let replacement = match c {
            '-' => "_",
            ':' => "_COLON_",
            '+' => "_PLUS_",
            '>' => "_GT_",
            '<' => "_LT_",
            '=' => "_EQ_",
            '~' => "_TILDE_",
            '!' => "_BANG_",
            '@' => "_CIRCA_",
            '#' => "_SHARP_",
            '\'' => "_SINGLEQUOTE_",
            '"' => "_DOUBLEQUOTE_",
            '%' => "_PERCENT_",
            '^' => "_CARET_",
            '&' => "_AMPERSAND_",
            '*' => "_STAR_",
            '|' => "_BAR_",
            '{' => "_LBRACE_",
            '}' => "_RBRACE_",
            '[' => "_LBRACK_",
            ']' => "_RBRACK_",
            '/' => "_SLASH_",
            '\\' => "_BSLASH_",
            '?' => "_QMARK_",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(replacement);
    }
    out
}

/// The type name an implementation is registered under: the value of a
/// type's symbol (`Point` -> `"user.Point"`, `String` -> `"String"`), or
/// for a class written with its package its run-time name (see
/// `class_name`).
fn type_name_expr(type_name: &str) -> Expr {
    if type_name == "nil" {
        Expr::String("nil".to_string())
    } else if let Some(class) = class_name(type_name) {
        Expr::String(class)
    } else {
        call("name", vec![Expr::Symbol(type_name.to_string())])
    }
}

/// One function per method name, in the order the names first appear: the
/// implementations of a name are its arities, written as separate forms
/// (`(valAt [this k]) (valAt [this k nf])`) or one grouped form.
fn method_fns(methods: &[ProtocolMethodImpl], fields: Option<Fields>) -> Vec<(String, Expr)> {
    let mut names: Vec<&str> = Vec::new();
    for method in methods {
        if !names.contains(&method.name.as_str()) {
            names.push(&method.name);
        }
    }
    names
        .into_iter()
        .map(|name| {
            let mut arities: Vec<FunctionArity> = methods
                .iter()
                .filter(|m| m.name == name)
                .filter_map(|m| match method_fn(m, fields) {
                    Expr::Fn { params, rest_param, body, hints } => Some(FunctionArity { params, rest_param, body, hints }),
                    _ => None,
                })
                .collect();
            let function = if arities.len() == 1 {
                let arity = arities.pop().expect("one arity");
                Expr::Fn { params: arity.params, rest_param: arity.rest_param, body: arity.body, hints: arity.hints }
            } else {
                Expr::FnMulti { arities }
            };
            (name.to_string(), function)
        })
        .collect()
}

/// Register `methods` of `protocol` for the type named `type_name`: with
/// its `fields`, the type's own (a `defrecord`'s or `deftype`'s), which
/// come before an implementation in a value's metadata; without, an
/// extension (`extend-type`), which comes after.
///
/// `protocol` may be a Rust trait an `ns` imports, as for `reify`: its
/// methods are keyed by the trait's path, and the trait is marked, for the
/// bridge, as implemented with them (see `rust_trait`), so the type's
/// values are passed where Rust takes the trait.
pub fn extend(type_name: &str, protocol: &str, methods: &[ProtocolMethodImpl], fields: Option<Fields>) -> Vec<Expr> {
    let register = if fields.is_some() { "__clorus_protocol_implement" } else { "__clorus_protocol_extend" };
    let rust_path = crate::classes::rust_path(protocol);
    let mut forms: Vec<Expr> = method_fns(methods, fields)
        .into_iter()
        .map(|(name, function)| {
            let key = match &rust_path {
                Some(path) => Expr::String(format!("{path}/{name}")),
                None => method_key(protocol, &name),
            };
            call(register, vec![key, type_name_expr(type_name), function])
        })
        .collect();
    if let Some(path) = &rust_path {
        forms.push(match rust_trait(path, methods) {
            // With the type's name: a closure constructing one returns it.
            Ok((path, named)) => call(RUST_REIFIED, vec![Expr::String(path), Expr::Vector(named), Expr::Nil, Expr::String(type_name.to_string())]),
            Err(message) => Expr::Error { message, pos: Default::default() },
        });
    }
    forms
}

/// Implementations of `IFn` make instances callable: they are not
/// protocol methods but the type's `invoke` function.
fn is_ifn(protocol: &str) -> bool {
    class_name(protocol).unwrap_or_else(|| protocol.to_string()) == "IFn"
}

/// The `invoke` function of a type from its `IFn` methods (one per arity),
/// or nil when it implements none; the other implementations, IFn's
/// `applyTo` among them.
fn split_invoke(
    protocols: &[(String, Vec<ProtocolMethodImpl>)],
    fields: Option<Fields>,
) -> (Expr, Vec<(String, Vec<ProtocolMethodImpl>)>) {
    let mut invoke = Expr::Nil;
    let mut others = Vec::new();
    for (protocol, methods) in protocols {
        if !is_ifn(protocol) {
            others.push((protocol.clone(), methods.clone()));
            continue;
        }
        let (invokes, rest): (Vec<_>, Vec<_>) = methods.iter().cloned().partition(|m| m.name == "invoke");
        if let Some((_, function)) = method_fns(&invokes, fields).pop() {
            invoke = function;
        }
        if !rest.is_empty() {
            others.push((protocol.clone(), rest));
        }
    }
    (invoke, others)
}

/// `(defrecord R [a b] P (m [this] ...))` or the `deftype` equivalent:
/// - `R`: the type, as the symbol `user.R`;
/// - its empty instance, from which instances are built;
/// - `->R`, and for a record `map->R`;
/// - the inline implementations, which see the fields as locals.
pub fn define_type(
    kind: TypeKind,
    name: &str,
    fields: &[String],
    field_hints: &[Option<String>],
    protocols: &[(String, Vec<ProtocolMethodImpl>)],
) -> Vec<Expr> {
    let typed = Fields { names: fields, hints: field_hints };
    // Each field's type, as the runtime converts what is stored in it.
    let field_types = Expr::Vector(
        (0..fields.len())
            .map(|i| typed.primitive(i).map_or(Expr::Nil, |p| Expr::Keyword(p.to_string())))
            .collect(),
    );
    let prototype = Expr::Symbol(prototype_name(name));
    let kind_keyword = match kind {
        TypeKind::Record => "record",
        TypeKind::Type => "type",
    };
    let field_keywords = || fields.iter().map(|f| Expr::Keyword(f.clone())).collect::<Vec<_>>();
    let declared = declared_names(protocols);
    let new_instance = |field_map: Expr| call("__clorus_new_instance", vec![prototype.clone(), field_map]);
    // Positional parameters with names no field can shadow.
    let params: Vec<String> = (0..fields.len()).map(|i| format!("__clorus_field{i}")).collect();
    let (invoke, protocols) = split_invoke(protocols, Some(typed));

    let mut forms = vec![
        Expr::Def {
            name: name.to_string(),
            value: Some(Box::new(call("symbol", vec![qualified(name)]))),
            metadata: None,
        },
        Expr::Def {
            name: prototype_name(name),
            value: Some(Box::new(call(
                "__clorus_define_type",
                vec![
                    Expr::Keyword(kind_keyword.to_string()),
                    call("name", vec![Expr::Symbol(name.to_string())]),
                    Expr::Vector(field_keywords()),
                    Expr::Nil,
                    invoke,
                    field_types,
                    declared,
                ],
            ))),
            metadata: None,
        },
        Expr::Defn {
            name: format!("->{name}"),
            params: params.iter().cloned().map(Pattern::Symbol).collect(),
            rest_param: None,
            body: Box::new(call(
                NEW_RECORD,
                std::iter::once(prototype.clone()).chain(params.iter().cloned().map(Expr::Symbol)).collect(),
            )),
            metadata: Some(factory_metadata(
                &format!("([{}])", fields.join(" ")),
                &format!("A new {name} of the given field values, in the order its fields are declared."),
            )),
            // A primitive field's argument is converted as the field holds it.
            hints: Hints { params: field_hints.to_vec(), ret: None },
        },
    ];
    if kind == TypeKind::Record {
        let m = "__clorus_map".to_string();
        forms.push(Expr::Defn {
            name: format!("map->{name}"),
            params: vec![Pattern::Symbol(m.clone())],
            rest_param: None,
            body: Box::new(new_instance(Expr::Symbol(m))),
            metadata: Some(factory_metadata(
                "([m])",
                &format!("A new {name} from the map m: its fields' values under their keywords, other keys kept as the record's own."),
            )),
            hints: Default::default(),
        });
    }
    for (protocol, methods) in &protocols {
        forms.extend(extend(name, protocol, methods, Some(typed)));
    }
    // The form's value, as `defrecord`'s is the class: the type.
    forms.push(Expr::Symbol(name.to_string()));
    forms
}

/// `(defmulti name dispatch-fn :default d :hierarchy h)`: `name` is a
/// MultiFn value (see `clorus.core`) holding its method table.
pub fn defmulti(
    name: &str,
    dispatch_fn: Expr,
    options: Vec<(String, Expr)>,
    metadata: Option<Vec<(Expr, Expr)>>,
) -> Expr {
    let option = |key: &str| options.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    Expr::Def {
        name: name.to_string(),
        value: Some(Box::new(call(
            "__clorus_multi_new",
            vec![
                Expr::String(name.to_string()),
                dispatch_fn,
                option("default").unwrap_or_else(|| Expr::Keyword("default".to_string())),
                option("hierarchy").unwrap_or(Expr::Nil),
            ],
        ))),
        metadata,
    }
}

/// `(defmethod name dispatch-value [params] body...)`: adds the method to
/// the MultiFn `name`.
pub fn defmethod(name: &str, dispatch_value: Expr, method: Expr) -> Expr {
    call("__clorus_multi_add_method", vec![Expr::Symbol(name.to_string()), dispatch_value, method])
}

/// `(m [this x] body...)`, or `(m ([this] ...) ([this x] ...))` with one
/// list per arity, inside `extend-protocol` or `reify`: one implementation
/// per arity.
pub(crate) fn method_impls(form: &Expr) -> Result<Vec<ProtocolMethodImpl>, String> {
    // `(^Div render [this] ...)`: the hint is the type of the method's value.
    let (form, returns) = match form {
        Expr::Hinted { tag, expr } => (expr.as_ref(), Some(tag.clone())),
        form => (form, None),
    };
    let (name, rest): (String, Vec<Expr>) = match form {
        Expr::Call { func, args, .. } => (func.clone(), args.clone()),
        Expr::List(items, ..) => match items.split_first() {
            Some((Expr::Symbol(name), rest)) => (name.clone(), rest.to_vec()),
            _ => return Err(format!("expected a method implementation, got {form:?}")),
        },
        _ => return Err(format!("expected a method implementation, got {form:?}")),
    };
    let arity = |params: &[Expr], body: &[Expr]| -> Result<ProtocolMethodImpl, String> {
        let params = params.iter().map(pattern_from_form).collect::<Result<Vec<_>, _>>()?;
        // An empty body returns nil, as an empty fn body does.
        let body = match body {
            [] => Expr::Nil,
            [single] => single.clone(),
            many => Expr::Do { exprs: many.to_vec() },
        };
        Ok(ProtocolMethodImpl { name: name.clone(), params, body: Box::new(body), returns: returns.clone() })
    };
    if let Some((Expr::Vector(params), body)) = rest.split_first() {
        return Ok(vec![arity(params, body)?]);
    }
    rest.iter()
        .map(|form| match form {
            Expr::List(items, ..) => match items.split_first() {
                Some((Expr::Vector(params), body)) => arity(params, body),
                _ => Err(format!("method {name} needs a parameter vector")),
            },
            _ => Err(format!("method {name} needs a parameter vector")),
        })
        .collect::<Result<Vec<_>, _>>()
        .and_then(|arities| {
            if arities.is_empty() {
                Err(format!("method {name} needs a parameter vector"))
            } else {
                Ok(arities)
            }
        })
}

/// Split `[Head impl impl Head impl ...]` into groups, a new group starting
/// at each form `is_head` accepts.
fn groups(args: &[Expr], is_head: impl Fn(&Expr) -> bool) -> Result<Vec<(Expr, Vec<ProtocolMethodImpl>)>, String> {
    let mut out: Vec<(Expr, Vec<ProtocolMethodImpl>)> = Vec::new();
    for arg in args {
        if is_head(arg) {
            out.push((arg.clone(), Vec::new()));
        } else {
            let group = out.last_mut().ok_or("method implementation before any type or protocol")?;
            group.1.extend(method_impls(arg)?);
        }
    }
    Ok(out)
}

fn type_name_of(form: &Expr) -> Result<String, String> {
    match form {
        Expr::Symbol(s) => Ok(s.clone()),
        Expr::Nil => Ok("nil".to_string()),
        other => Err(format!("expected a type name, got {other:?}")),
    }
}

/// `(extend-protocol P Type1 (m ...) ... Type2 (m ...) ...)`.
fn extend_protocol(args: &[Expr]) -> Result<Expr, String> {
    let Some((Expr::Symbol(protocol), rest)) = args.split_first() else {
        return Err("extend-protocol needs a protocol name".to_string());
    };
    let mut forms = Vec::new();
    for (type_form, methods) in groups(rest, |e| matches!(e, Expr::Symbol(_) | Expr::Nil))? {
        forms.extend(extend(&type_name_of(&type_form)?, protocol, &methods, None));
    }
    Ok(Expr::Do { exprs: forms })
}

/// `(reify P (m [this] ...) ...)`: an instance of a new type whose methods
/// are its own closures.
fn reify(args: &[Expr]) -> Result<Expr, String> {
    let mut protocols = Vec::new();
    for (protocol_form, methods) in groups(args, |e| matches!(e, Expr::Symbol(_)))? {
        protocols.push((type_name_of(&protocol_form)?, methods));
    }
    reified(protocols)
}

/// `(proxy [Class Interface*] [args*] (method [params*] body*)*)`, as
/// Clojure's: an instance of a new type extending the class and
/// implementing the interfaces, each method's body seeing the instance as
/// `this`. The constructor arguments are evaluated and unused: the host
/// classes Clorus has take none. A method may have several arities
/// (`(write ([x] ...) ([buf off len] ...))`); it belongs to the declared
/// interface that has it (`deref` to IDeref), else to the class.
fn proxy(args: &[Expr]) -> Result<Expr, String> {
    let (Some(Expr::Vector(classes)), Some(Expr::Vector(constructor_args))) = (args.first(), args.get(1)) else {
        return Err("proxy needs a vector of a class and interfaces, then a vector of constructor arguments".to_string());
    };
    let names: Vec<String> = classes.iter().map(type_name_of).collect::<Result<_, _>>()?;
    if names.is_empty() {
        return Err("proxy needs a class or interface to extend".to_string());
    }
    let mut protocols: Vec<(String, Vec<ProtocolMethodImpl>)> = names.iter().map(|n| (n.clone(), Vec::new())).collect();
    for form in &args[2..] {
        for mut method in method_impls(form)? {
            method.params.insert(0, Pattern::Symbol("this".to_string()));
            let owner = names
                .iter()
                .position(|n| host_interface(n).is_some_and(|i| host_interface_has(i, &method.name)))
                .unwrap_or(0);
            protocols[owner].1.push(method);
        }
    }
    let instance = reified(protocols)?;
    Ok(Expr::Do { exprs: constructor_args.iter().cloned().chain([instance]).collect() })
}

/// A reify of `protocols`, each with its methods. A protocol may be a Rust
/// trait an `ns` imports (`(:rust [geo::Shape])`): its methods are keyed by
/// the trait's path, and the instance is marked, for the bridge, as
/// implementing the trait with them (see `rust_trait`).
fn reified(protocols: Vec<(String, Vec<ProtocolMethodImpl>)>) -> Result<Expr, String> {
    let declared = declared_names(&protocols);
    let (invoke, protocols) = split_invoke(&protocols, None);
    let mut entries = Vec::new();
    let mut traits = Vec::new();
    for (protocol, methods) in &protocols {
        let rust_path = crate::classes::rust_path(protocol);
        if let Some(path) = &rust_path {
            traits.push(rust_trait(path, methods)?);
        }
        for (name, function) in method_fns(methods, None) {
            let key = match &rust_path {
                Some(path) => Expr::String(format!("{path}/{name}")),
                None => method_key(protocol, &name),
            };
            entries.push((key, function));
        }
    }
    let prototype = call(
        "__clorus_define_type",
        vec![
            Expr::Keyword("reify".to_string()),
            qualified("reify"),
            Expr::Vector(vec![]),
            Expr::Map(entries),
            invoke,
            Expr::Nil,
            declared,
        ],
    );
    let instance = call("__clorus_new_instance", vec![prototype, Expr::Nil]);
    Ok(traits.into_iter().fold(instance, |instance, (path, methods)| {
        call(RUST_REIFIED, vec![Expr::String(path), Expr::Vector(methods), instance])
    }))
}

/// The compiler primitive marking a reify (or, with `nil` for the
/// instance, a type's methods) as implementing a Rust trait:
/// `(__clorus_rust_reified "geo::Shape" [["area" 0] ["label" 1]] instance)`
/// is the instance; the trait's path and each method's name and arity
/// (besides the value itself), and the Rust type of its value when a hint
/// gives one (`["render" 2 "gpui::Div"]`), are what the bridge implements
/// the trait with.
pub const RUST_REIFIED: &str = "__clorus_rust_reified";

/// The trait at `path` and its methods' names and arities, as
/// `RUST_REIFIED` takes them: a Rust method has one arity, and takes the
/// value it is called on.
fn rust_trait(path: &str, methods: &[ProtocolMethodImpl]) -> Result<(String, Vec<Expr>), String> {
    let mut named: Vec<Expr> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for method in methods {
        if seen.contains(&method.name.as_str()) {
            return Err(format!("{path}/{}: a Rust trait's method has one arity, so a reify defines it once", method.name));
        }
        let Some(arity) = method.params.len().checked_sub(1) else {
            return Err(format!("{path}/{}: a method takes the value it is called on first, as [this ...]", method.name));
        };
        seen.push(&method.name);
        let mut parts = vec![Expr::String(method.name.clone()), Expr::Long(arity as i64)];
        // A hint naming an imported Rust type, by its path.
        if let Some(hint) = &method.returns {
            parts.push(Expr::String(crate::classes::rust_path(hint).unwrap_or_else(|| hint.clone())));
        }
        named.push(Expr::Vector(parts));
    }
    Ok((path.to_string(), named))
}

/// Calls whose head is protocol or type syntax, rewritten; others as is.
pub fn lower_call(func: &str, args: Vec<Expr>) -> Result<Expr, String> {
    match func {
        "extend-protocol" => extend_protocol(&args),
        "reify" => reify(&args),
        "proxy" => proxy(&args),
        // (new T args*) is (T. args*), Clojure's special form.
        "new" => match args.split_first() {
            Some((Expr::Symbol(class), rest)) => lower_call(&format!("{class}."), rest.to_vec()),
            _ => Err("new takes a class name, then its arguments: (new Classname args*)".to_string()),
        },
        // (.-field x) reads a field.
        _ if func.starts_with(".-") && func.len() > 2 => match args.as_slice() {
            [target] => Ok(call(FIELD, vec![target.clone(), Expr::Keyword(func[2..].to_string())])),
            _ => Err(format!("({func} x) takes exactly one argument")),
        },
        // (T. a b) constructs a T, a record or type.
        _ if func.len() > 1 && func.ends_with('.') && !func.starts_with('.') => {
            let class = &func[..func.len() - 1];
            match crate::classes::resolve(class) {
                // (IllegalArgumentException. "message" cause) is an exception
                // of that class.
                Some(crate::classes::Resolved::Host(c)) if c.is_throwable() || c.name == "ExceptionInfo" => {
                    let mut args = args;
                    args.insert(0, Expr::String(c.name.to_string()));
                    Ok(call(&host_constructor("exception"), args))
                }
                // A host class's constructor is a function of clorus.compat.jvm's,
                // as its static methods are: (StringWriter.) calls
                // clorus.compat.jvm/new-StringWriter, (Object.) a value with an
                // identity of its own.
                Some(crate::classes::Resolved::Host(c)) => Ok(call(&host_constructor(c.name), args)),
                // A record's or type's, by its qualified name (an imported
                // `Point`, or `my.app.Point`): its namespace's ->Point.
                Some(crate::classes::Resolved::Type(qualified)) => {
                    let (namespace, name) = qualified.rsplit_once('.').expect("a qualified class name");
                    Ok(call(&format!("{}/->{name}", namespace.replace('_', "-")), args))
                }
                None => match not_imported(class) {
                    Some(message) => Err(message),
                    None => Ok(call(&format!("->{class}"), args)),
                },
            }
        }
        // (.m target args*) calls target's method m.
        _ if func.len() > 1 && func.starts_with('.') && !func.starts_with("..") => match args.split_first() {
            Some((target, rest)) => Ok(method_call(target, &func[1..], rest)),
            None => Err(format!("Malformed member expression, expecting ({func} target ...)")),
        },
        // (. target m args*) and (. target (m args*)), as Clojure's `.`: a
        // class's static member when the target names a class that has
        // them ((. Math abs -1) is (Math/abs -1)), else a method of the
        // target's value.
        "." => {
            let (target, member, rest) = match args.as_slice() {
                [target, Expr::Symbol(member), rest @ ..] => (target, member, rest),
                [target, Expr::Call { func: member, args: rest, .. }] => (target, member, rest.as_slice()),
                _ => return Err("Malformed member expression, expecting (. target member ...)".to_string()),
            };
            let member = member_name(member);
            if let Expr::Symbol(class) = target
                && let Some(core) = host_static_method(&format!("{class}/{member}")) {
                    return Ok(call(&core, rest.to_vec()));
                }
            Ok(method_call(target, member, rest))
        }
        _ => Ok(call(func, args)),
    }
}

/// A member's name as `.` reads it: its name part, as Clojure's, so a
/// method syntax-quote qualified (`clojure.pprint/pushThreadBindings`) is
/// the method it names.
fn member_name(member: &str) -> &str {
    match member.split_once('/') {
        Some((ns, name)) if !ns.is_empty() && !name.is_empty() => name,
        _ => member,
    }
}

/// `(.method target args…)`: the runtime finds the method on the target.
fn method_call(target: &Expr, method: &str, args: &[Expr]) -> Expr {
    call(
        "__clorus_method_call",
        vec![target.clone(), Expr::String(method.to_string()), Expr::Vector(args.to_vec())],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The forms `source` lowers to, compiled in namespace `ns`.
    fn lowered(ns: &str, source: &str) -> Vec<Expr> {
        crate::classes::set_namespace(ns);
        crate::parse_and_expand(source).unwrap()
    }

    fn calls<'e>(expr: &'e Expr, name: &str, found: &mut Vec<&'e [Expr]>) {
        match expr {
            Expr::Call { func, args, .. } => {
                if func == name {
                    found.push(args);
                }
                args.iter().for_each(|a| calls(a, name, found));
            }
            Expr::Def { value: Some(value), .. } => calls(value, name, found),
            Expr::Do { exprs } => exprs.iter().for_each(|e| calls(e, name, found)),
            Expr::Map(entries) => entries.iter().for_each(|(k, v)| {
                calls(k, name, found);
                calls(v, name, found)
            }),
            _ => {}
        }
    }

    #[test]
    fn a_reify_of_a_rust_trait_is_marked_with_its_methods() {
        crate::classes::import_rust("test.reify-rust", "Shape", "geo::Shape");
        let forms = lowered("test.reify-rust", "(def sq (reify Shape (area [this] 4.0) (label [this prefix] prefix)))");
        let mut marks = Vec::new();
        calls(&forms[0], RUST_REIFIED, &mut marks);
        let [mark] = marks.as_slice() else { panic!("one mark: {forms:?}") };
        assert_eq!(mark[0], Expr::String("geo::Shape".into()));
        let pair = |name: &str, arity: i64| Expr::Vector(vec![Expr::String(name.into()), Expr::Long(arity)]);
        assert_eq!(mark[1], Expr::Vector(vec![pair("area", 0), pair("label", 1)]));
        // Its methods are keyed by the trait's path, as the bridge calls them.
        let text = format!("{forms:?}");
        assert!(text.contains("String(\"geo::Shape/area\")"), "{text}");
        // A protocol's reify is not marked.
        let protocol = lowered("test.reify-protocol", "(def p (reify Shape (area [this] 4.0)))");
        let mut none = Vec::new();
        calls(&protocol[0], RUST_REIFIED, &mut none);
        assert!(none.is_empty(), "{protocol:?}");
    }

    #[test]
    fn a_hint_on_a_methods_name_is_the_type_of_its_value() {
        crate::classes::import_rust("test.reify-hint", "Render", "ui::Render");
        crate::classes::import_rust("test.reify-hint", "Div", "ui::Div");
        let forms = lowered("test.reify-hint", "(def v (reify Render (^Div render [this cx] 1) (^\"Vec<u8>\" bytes [this] [])))");
        let mut marks = Vec::new();
        calls(&forms[0], RUST_REIFIED, &mut marks);
        let [mark] = marks.as_slice() else { panic!("one mark: {forms:?}") };
        let hinted = |name: &str, arity: i64, hint: &str| {
            Expr::Vector(vec![Expr::String(name.into()), Expr::Long(arity), Expr::String(hint.into())])
        };
        // An imported type by its path; any other as written.
        assert_eq!(mark[1], Expr::Vector(vec![hinted("render", 1, "ui::Div"), hinted("bytes", 0, "Vec<u8>")]));
        // On a call, the hint is the form's and changes nothing of the call.
        let call = crate::parse_and_expand("(^String str 1)").unwrap();
        assert!(matches!(&call[0], Expr::Hinted { tag, expr } if tag == "String" && matches!(expr.as_ref(), Expr::Call { func, .. } if func == "str")), "{call:?}");
    }

        #[test]
    fn a_rust_traits_method_has_one_arity() {
        crate::classes::import_rust("test.reify-arity", "Shape", "geo::Shape");
        let forms = lowered("test.reify-arity", "(reify Shape (area [this] 1.0) (area [this x] x))");
        let text = format!("{forms:?}");
        assert!(text.contains("a Rust trait's method has one arity"), "{text}");
    }

    #[test]
    fn host_members_are_clorus_hosts_vars_and_read_back_as_written() {
        assert_eq!(host_static_method("Math/floor").as_deref(), Some("clorus.compat.jvm/Math-floor"));
        assert_eq!(host_static_method("java.lang.StrictMath/sqrt").as_deref(), Some("clorus.compat.jvm/Math-sqrt"));
        assert_eq!(host_static_method("Foo/bar"), None);
        assert_eq!(host_static_method("Long/MAX_VALUE"), None, "a field the compiler inlines");
        assert_eq!(host_constructor("File"), "clorus.compat.jvm/new-File");
        assert_eq!(static_member_named("clorus.compat.jvm/Math-floor").as_deref(), Some("Math/floor"));
        assert_eq!(static_member_named("clorus.compat.jvm/RoundingMode-HALF_UP").as_deref(), Some("RoundingMode/HALF_UP"));
        assert_eq!(static_member_named("clorus.compat.jvm/new-File"), None, "a constructor, not a static member");
        assert_eq!(static_member_named("my.app/Math-floor"), None);
        assert_eq!(constructor_class("clorus.compat.jvm/new-File"), Some("File"));
        assert_eq!(constructor_class("clorus.compat.jvm/Math-floor"), None);
        assert_eq!(constructor_class("my.app/new-File"), None);
    }

    #[test]
    fn munges_as_clojure() {
        assert_eq!(munge("my-ns.core"), "my_ns.core");
        assert_eq!(munge("ok?"), "ok_QMARK_");
        assert_eq!(munge("Point"), "Point");
    }
}
