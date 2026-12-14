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

use crate::ast::{Expr, Pattern, ProtocolMethod, ProtocolMethodImpl};
use crate::destructure::{pattern_from_form, pattern_names};

/// Key under which a protocol value keeps its name.
pub const PROTOCOL_KEY: &str = "__protocol__";
/// Local holding an inline method's receiver, so fields can be read from it
/// whatever the receiver parameter's pattern is.
const RECEIVER: &str = "__clorus_receiver";

fn call(func: &str, args: Vec<Expr>) -> Expr {
    Expr::Call { func: func.to_string(), args }
}

/// `p/Shape` -> `Shape`.
fn simple_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn method_key(protocol: &str, method: &str) -> String {
    format!("{}/{}", simple_name(protocol), method)
}

/// `(defprotocol P (m [this x]) ...)`.
pub fn defprotocol(name: &str, methods: &[ProtocolMethod]) -> Expr {
    let mut forms = vec![Expr::Def {
        name: name.to_string(),
        value: Box::new(Expr::Map(vec![(
            Expr::Keyword(PROTOCOL_KEY.to_string()),
            Expr::String(simple_name(name).to_string()),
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
                    Expr::String(method_key(name, &method.name)),
                    Expr::Vector(params.into_iter().map(Expr::Symbol).collect()),
                ],
            )),
            metadata: None,
        });
    }
    Expr::Do { exprs: forms }
}

/// An implementation as a function value. With `fields`, the method is
/// an inline method of a record or type: its fields are locals.
fn method_fn(method: &ProtocolMethodImpl, fields: Option<&[String]>) -> Expr {
    let (Some(fields), Some(receiver)) = (fields, method.params.first()) else {
        return Expr::Fn { params: method.params.clone(), rest_param: None, body: method.body.clone() };
    };
    let shadowed: Vec<String> = method.params.iter().flat_map(pattern_names).collect();
    let mut bindings = vec![(receiver.clone(), Box::new(Expr::Symbol(RECEIVER.to_string())))];
    for field in fields.iter().filter(|f| !shadowed.contains(f)) {
        let read = call("get", vec![Expr::Symbol(RECEIVER.to_string()), Expr::Keyword(field.clone())]);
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
    call("str", vec![call("__clorus_ns_class_prefix", vec![]), Expr::String(format!(".{}", munge(suffix)))])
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
                    Expr::String(method_key(protocol, &method.name)),
                    type_name_expr(type_name),
                    method_fn(method, fields),
                ],
            )
        })
        .collect()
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
    let mut entries = Vec::new();
    for (protocol_form, methods) in groups(args, |e| matches!(e, Expr::Symbol(_)))? {
        let protocol = type_name_of(&protocol_form)?;
        for method in &methods {
            entries.push((Expr::String(method_key(&protocol, &method.name)), method_fn(method, None)));
        }
    }
    let prototype = call(
        "__clorus_define_type",
        vec![Expr::Keyword("reify".to_string()), qualified("reify"), Expr::Vector(vec![]), Expr::Map(entries)],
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
            [target] => Ok(call("get", vec![target.clone(), Expr::Keyword(func[2..].to_string())])),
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
