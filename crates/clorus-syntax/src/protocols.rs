//! Protocols, records and types, lowered to plain forms before code
//! generation (as `destructure` does for patterns).
//!
//! - `(defprotocol P (m [this x]))` defines `P` as a value and `m` as an
//!   ordinary function that dispatches through the runtime:
//!   `(def P {:__protocol__ "P"})`
//!   `(defn m [a0 a1] (__clorus_protocol_invoke "P/m" [a0 a1]))`.
//! - Every implementation -- `extend-type`, `extend-protocol`, the inline
//!   methods of `defrecord`/`deftype` -- is an ordinary `fn` registered for
//!   a type: `(__clorus_protocol_extend "P/m" "Type" (fn [this x] ...))`.
//!   Inline methods see the type's fields as locals.
//! - `(reify P (m [this] ...))` is an instance of a new type whose methods
//!   are its own closures.
//! - `defrecord`/`deftype` define the type (its name, as a symbol, for
//!   `instance?` and `class`) and its constructors; see `define_type`.
//!   `(T. a b)` is `(->T a b)` and `(.-f x)` is `(get x :f)`.

use crate::ast::{Expr, FunctionArity, Pattern, ProtocolMethod, ProtocolMethodImpl};
use crate::destructure::{pattern_from_form, pattern_names};

/// Key under which a protocol value keeps its name.
pub const PROTOCOL_KEY: &str = "__protocol__";
/// Local holding an inline method's receiver, so fields can be read from it
/// whatever the receiver parameter's pattern is.
const RECEIVER: &str = "__clorus_receiver";

fn call(func: &str, args: Vec<Expr>) -> Expr {
    Expr::Call { func: func.to_string(), args }
}

/// The compile-time primitives naming the namespace being compiled:
/// `(__clorus_ns_qualified "x")` is the string `"<ns>/x"`, and
/// `(__clorus_ns_class_prefix)` the namespace as Clojure spells it in class
/// names (see `munge`).
pub const NS_QUALIFIED: &str = "__clorus_ns_qualified";
pub const NS_CLASS_PREFIX: &str = "__clorus_ns_class_prefix";

/// The key implementations of `method` are registered under:
/// `"<protocol's ns>/<protocol>/<method>"`, from the protocol value named
/// by `protocol` as written (`Shape`, `geo/Shape`).
/// Clojure's host interfaces a type can implement, which the runtime
/// consults (deref calls IDeref's deref, realized? IPending's isRealized):
/// their methods are keyed by the interface's class name, not a protocol var.
const HOST_INTERFACES: &[&str] = &["IDeref", "IPending"];

fn host_interface(protocol: &str) -> Option<&str> {
    let short = protocol.strip_prefix("clojure.lang.").unwrap_or(protocol);
    HOST_INTERFACES.iter().copied().find(|name| *name == short)
}

fn method_key(protocol: &str, method: &str) -> Expr {
    if let Some(interface) = host_interface(protocol) {
        return Expr::String(format!("clojure.lang.{interface}/{method}"));
    }
    call(
        "str",
        vec![
            call("get", vec![Expr::Symbol(protocol.to_string()), Expr::Keyword(PROTOCOL_KEY.to_string())]),
            Expr::String(format!("/{method}")),
        ],
    )
}

/// `(defprotocol P (m [this x]) ...)`: `P` is a value naming the protocol
/// by its namespace (`{:__protocol__ "geo/P"}`), so protocols of the same
/// name in different namespaces stay distinct.
pub fn defprotocol(name: &str, methods: &[ProtocolMethod]) -> Expr {
    let mut forms = vec![Expr::Def {
        name: name.to_string(),
        value: Box::new(Expr::Map(vec![(
            Expr::Keyword(PROTOCOL_KEY.to_string()),
            call(NS_QUALIFIED, vec![Expr::String(name.to_string())]),
        )])),
        metadata: None,
    }];
    for method in methods {
        // Fresh parameter names: the declared ones may repeat (`[_ _]`).
        let params: Vec<String> = (0..method.params.len()).map(|i| format!("__clorus_arg{i}")).collect();
        forms.push(Expr::Defn {
            name: method.name.clone(),
            params: params.iter().cloned().map(Pattern::Symbol).collect(),
            rest_param: None,
            body: Box::new(call(
                "__clorus_protocol_invoke",
                vec![
                    // A constant: the method is defined in the protocol's namespace.
                    call(NS_QUALIFIED, vec![Expr::String(format!("{name}/{}", method.name))]),
                    Expr::Vector(params.into_iter().map(Expr::Symbol).collect()),
                ],
            )),
            metadata: None,
        });
    }
    Expr::Do { exprs: forms }
}

/// The runtime's field read: a record's or type's field, by keyword.
const FIELD: &str = "__clorus_field";

/// An implementation as a function value. With `fields`, the method is
/// an inline method of a record or type: its fields are locals.
fn method_fn(method: &ProtocolMethodImpl, fields: Option<&[String]>) -> Expr {
    let (Some(fields), Some(receiver)) = (fields, method.params.first()) else {
        return Expr::Fn { params: method.params.clone(), rest_param: None, body: method.body.clone() };
    };
    let shadowed: Vec<String> = method.params.iter().flat_map(pattern_names).collect();
    let mut bindings = vec![(receiver.clone(), Box::new(Expr::Symbol(RECEIVER.to_string())))];
    for field in fields.iter().filter(|f| !shadowed.contains(f)) {
        let read = call(FIELD, vec![Expr::Symbol(RECEIVER.to_string()), Expr::Keyword(field.clone())]);
        bindings.push((Pattern::Symbol(field.clone()), Box::new(read)));
    }
    let mut params = vec![Pattern::Symbol(RECEIVER.to_string())];
    params.extend(method.params[1..].iter().cloned());
    Expr::Fn {
        params,
        rest_param: None,
        body: Box::new(Expr::Let { bindings, body: method.body.clone() }),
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
/// for a class written with its package the class name alone
/// (`java.lang.String` -> `"String"`).
fn type_name_expr(type_name: &str) -> Expr {
    if type_name == "nil" {
        Expr::String("nil".to_string())
    } else if let Some((_, class)) = type_name.rsplit_once('.') {
        Expr::String(class.to_string())
    } else {
        call("name", vec![Expr::Symbol(type_name.to_string())])
    }
}

/// Register `methods` of `protocol` for the type named `type_name`.
pub fn extend(type_name: &str, protocol: &str, methods: &[ProtocolMethodImpl], fields: Option<&[String]>) -> Vec<Expr> {
    methods
        .iter()
        .map(|method| {
            call(
                "__clorus_protocol_extend",
                vec![
                    method_key(protocol, &method.name),
                    type_name_expr(type_name),
                    method_fn(method, fields),
                ],
            )
        })
        .collect()
}

/// Implementations of `IFn` make instances callable: they are not
/// protocol methods but the type's `invoke` function.
fn is_ifn(protocol: &str) -> bool {
    matches!(protocol, "IFn" | "clojure.lang.IFn")
}

/// The `invoke` function of a type from its `IFn` methods (one per arity),
/// or nil when it implements none; the other protocols' implementations.
fn split_invoke<'a>(
    protocols: &'a [(String, Vec<ProtocolMethodImpl>)],
    fields: Option<&[String]>,
) -> (Expr, Vec<&'a (String, Vec<ProtocolMethodImpl>)>) {
    let mut arities = Vec::new();
    let mut others = Vec::new();
    for entry in protocols {
        if is_ifn(&entry.0) {
            for method in entry.1.iter().filter(|m| m.name == "invoke") {
                if let Expr::Fn { params, rest_param, body } = method_fn(method, fields) {
                    arities.push(FunctionArity { params, rest_param, body });
                }
            }
        } else {
            others.push(entry);
        }
    }
    let invoke = match arities.len() {
        0 => Expr::Nil,
        1 => {
            let arity = arities.pop().expect("one arity");
            Expr::Fn { params: arity.params, rest_param: arity.rest_param, body: arity.body }
        }
        _ => Expr::FnMulti { arities },
    };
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
    protocols: &[(String, Vec<ProtocolMethodImpl>)],
) -> Vec<Expr> {
    let prototype = Expr::Symbol(prototype_name(name));
    let kind_keyword = match kind {
        TypeKind::Record => "record",
        TypeKind::Type => "type",
    };
    let field_keywords = || fields.iter().map(|f| Expr::Keyword(f.clone())).collect::<Vec<_>>();
    let new_instance = |field_map: Expr| call("__clorus_new_instance", vec![prototype.clone(), field_map]);
    // Positional parameters with names no field can shadow.
    let params: Vec<String> = (0..fields.len()).map(|i| format!("__clorus_field{i}")).collect();
    let (invoke, protocols) = split_invoke(protocols, Some(fields));

    let mut forms = vec![
        Expr::Def {
            name: name.to_string(),
            value: Box::new(call("symbol", vec![qualified(name)])),
            metadata: None,
        },
        Expr::Def {
            name: prototype_name(name),
            value: Box::new(call(
                "__clorus_define_type",
                vec![
                    Expr::Keyword(kind_keyword.to_string()),
                    call("name", vec![Expr::Symbol(name.to_string())]),
                    Expr::Vector(field_keywords()),
                    Expr::Nil,
                    invoke,
                ],
            )),
            metadata: None,
        },
        Expr::Defn {
            name: format!("->{name}"),
            params: params.iter().cloned().map(Pattern::Symbol).collect(),
            rest_param: None,
            body: Box::new(new_instance(Expr::Map(
                field_keywords().into_iter().zip(params.iter().cloned().map(Expr::Symbol)).collect(),
            ))),
            metadata: None,
        },
    ];
    if kind == TypeKind::Record {
        let m = "__clorus_map".to_string();
        forms.push(Expr::Defn {
            name: format!("map->{name}"),
            params: vec![Pattern::Symbol(m.clone())],
            rest_param: None,
            body: Box::new(new_instance(Expr::Symbol(m))),
            metadata: None,
        });
    }
    for (protocol, methods) in protocols {
        forms.extend(extend(name, protocol, methods, Some(fields)));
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
        value: Box::new(call(
            "__clorus_multi_new",
            vec![
                Expr::String(name.to_string()),
                dispatch_fn,
                option("default").unwrap_or_else(|| Expr::Keyword("default".to_string())),
                option("hierarchy").unwrap_or(Expr::Nil),
            ],
        )),
        metadata,
    }
}

/// `(defmethod name dispatch-value [params] body...)`: adds the method to
/// the MultiFn `name`.
pub fn defmethod(name: &str, dispatch_value: Expr, method: Expr) -> Expr {
    call("__clorus_multi_add_method", vec![Expr::Symbol(name.to_string()), dispatch_value, method])
}

/// `(m [this x] body...)` or `(m ([this] ...) ([this x] ...))` inside
/// `extend-protocol` or `reify`; only the single-arity form is supported.
fn method_impl(form: &Expr) -> Result<ProtocolMethodImpl, String> {
    let (name, rest): (String, Vec<Expr>) = match form {
        Expr::Call { func, args } => (func.clone(), args.clone()),
        Expr::List(items) => match items.split_first() {
            Some((Expr::Symbol(name), rest)) => (name.clone(), rest.to_vec()),
            _ => return Err(format!("expected a method implementation, got {form:?}")),
        },
        _ => return Err(format!("expected a method implementation, got {form:?}")),
    };
    let Some((Expr::Vector(params), body)) = rest.split_first() else {
        return Err(format!("method {name} needs a parameter vector"));
    };
    let params = params.iter().map(pattern_from_form).collect::<Result<Vec<_>, _>>()?;
    let body = match body {
        [single] => single.clone(),
        many => Expr::Do { exprs: many.to_vec() },
    };
    Ok(ProtocolMethodImpl { name, params, body: Box::new(body) })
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
            group.1.push(method_impl(arg)?);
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
    let (invoke, protocols) = split_invoke(&protocols, None);
    let mut entries = Vec::new();
    for (protocol, methods) in protocols {
        for method in methods {
            entries.push((method_key(protocol, &method.name), method_fn(method, None)));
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
        ],
    );
    Ok(call("__clorus_new_instance", vec![prototype, Expr::Nil]))
}

/// Calls whose head is protocol or type syntax, rewritten; others as is.
pub fn lower_call(func: &str, args: Vec<Expr>) -> Result<Expr, String> {
    match func {
        "extend-protocol" => extend_protocol(&args),
        "reify" => reify(&args),
        // (.-field x) reads a field.
        _ if func.starts_with(".-") && func.len() > 2 => match args.as_slice() {
            [target] => Ok(call(FIELD, vec![target.clone(), Expr::Keyword(func[2..].to_string())])),
            _ => Err(format!("({func} x) takes exactly one argument")),
        },
        // (T. a b) constructs a T.
        _ if func.len() > 1 && func.ends_with('.') && !func.starts_with('.') => {
            Ok(call(&format!("->{}", &func[..func.len() - 1]), args))
        }
        _ => Ok(call(func, args)),
    }
}

#[cfg(test)]
mod tests {
    use super::munge;

    #[test]
    fn munges_as_clojure() {
        assert_eq!(munge("my-ns.core"), "my_ns.core");
        assert_eq!(munge("ok?"), "ok_QMARK_");
        assert_eq!(munge("Point"), "Point");
    }
}
