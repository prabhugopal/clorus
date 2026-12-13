//! Destructuring, as Clojure's `destructure` does it.
//!
//! Binding forms (`[a b & more :as all]`, `{:keys [x] :or {x 0} :as m}`, and
//! any nesting of them) are read into [`Pattern`]s by [`pattern_from_form`],
//! the one reader for patterns. After macro expansion, [`lower`] rewrites
//! every pattern in `let`, `loop`, `fn`, `defn`, `letfn`, `defmethod` and
//! protocol methods into plain symbol bindings over `nth`, `nthnext` and
//! `get`, so the code generator only ever binds symbols.

use crate::ast::{CatchClause, Expr, FunctionArity, Pattern, ProtocolMethodImpl};
use std::sync::atomic::{AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Reading binding forms

/// Read a binding form into a pattern.
pub fn pattern_from_form(form: &Expr) -> Result<Pattern, String> {
    match form {
        Expr::Symbol(name) if name == "_" => Ok(Pattern::Ignore),
        Expr::Symbol(name) if name.contains('/') => {
            Err(format!("Can't bind a qualified name: {name}"))
        }
        Expr::Symbol(name) => Ok(Pattern::Symbol(name.clone())),
        Expr::Vector(items) => vector_pattern(items),
        Expr::Map(entries) => map_pattern(entries),
        other => Err(format!("Unsupported binding form: {}", describe(other))),
    }
}

fn vector_pattern(items: &[Expr]) -> Result<Pattern, String> {
    let mut elements = Vec::new();
    let mut rest = None;
    let mut as_binding = None;
    let mut index = 0;
    while index < items.len() {
        match &items[index] {
            Expr::Symbol(marker) if marker == "&" => {
                if rest.is_some() || as_binding.is_some() {
                    return Err("`&` must come once, before `:as`, in a vector binding".into());
                }
                let target = items
                    .get(index + 1)
                    .ok_or("`&` must be followed by a binding form")?;
                rest = Some(Box::new(pattern_from_form(target)?));
                index += 2;
            }
            Expr::Keyword(marker) if marker == "as" => {
                if index + 2 != items.len() {
                    return Err("`:as name` must end a vector binding".into());
                }
                as_binding = Some(binding_symbol(&items[index + 1], ":as")?);
                index += 2;
            }
            item => {
                if rest.is_some() {
                    return Err("Only `:as` may follow the `&` binding".into());
                }
                elements.push(pattern_from_form(item)?);
                index += 1;
            }
        }
    }
    Ok(Pattern::Vector { elements, rest, as_binding })
}

fn map_pattern(entries: &[(Expr, Expr)]) -> Result<Pattern, String> {
    let mut bindings = Vec::new();
    let mut defaults = Vec::new();
    let mut as_binding = None;

    for (left, right) in entries {
        if let Expr::Keyword(directive) = left {
            let (namespace, name) = match directive.rsplit_once('/') {
                Some((ns, name)) => (Some(ns), name),
                None => (None, directive.as_str()),
            };
            match name {
                "keys" | "strs" | "syms" => {
                    let Expr::Vector(names) = right else {
                        return Err(format!(":{directive} must be followed by a vector"));
                    };
                    for item in names {
                        let (item_ns, local) = key_name(item, directive)?;
                        let ns = item_ns.or(namespace.map(str::to_string));
                        let full = match &ns {
                            Some(ns) => format!("{ns}/{local}"),
                            None => local.clone(),
                        };
                        let key = match name {
                            "keys" => Expr::Keyword(full),
                            "strs" => Expr::String(full),
                            _ => Expr::Quote { expr: Box::new(Expr::Symbol(full)) },
                        };
                        bindings.push((Pattern::Symbol(local), key));
                    }
                    continue;
                }
                "as" if namespace.is_none() => {
                    as_binding = Some(binding_symbol(right, ":as")?);
                    continue;
                }
                "or" if namespace.is_none() => {
                    let Expr::Map(pairs) = right else {
                        return Err(":or must be followed by a map".into());
                    };
                    for (local, default) in pairs {
                        defaults.push((binding_symbol(local, ":or")?, default.clone()));
                    }
                    continue;
                }
                _ => {}
            }
        }
        bindings.push((pattern_from_form(left)?, right.clone()));
    }

    Ok(Pattern::Map { bindings, defaults, as_binding })
}

/// A name in `:keys`/`:strs`/`:syms`: a symbol or keyword, possibly
/// qualified. Returns (namespace, local name).
fn key_name(item: &Expr, directive: &str) -> Result<(Option<String>, String), String> {
    let text = match item {
        Expr::Symbol(s) | Expr::Keyword(s) => s,
        other => {
            return Err(format!(":{directive} names must be symbols, found {}", describe(other)))
        }
    };
    Ok(match text.rsplit_once('/') {
        Some((ns, local)) => (Some(ns.to_string()), local.to_string()),
        None => (None, text.clone()),
    })
}

fn binding_symbol(form: &Expr, context: &str) -> Result<String, String> {
    match form {
        Expr::Symbol(name) if !name.contains('/') => Ok(name.clone()),
        other => Err(format!("{context} expects a local name, found {}", describe(other))),
    }
}

fn describe(form: &Expr) -> String {
    match pattern_or_data(form) {
        Some(text) => text,
        None => "an unsupported form".to_string(),
    }
}

fn pattern_or_data(form: &Expr) -> Option<String> {
    Some(match form {
        Expr::Long(n) => n.to_string(),
        Expr::Double(d) => d.to_string(),
        Expr::String(s) => format!("{s:?}"),
        Expr::Keyword(k) => format!(":{k}"),
        Expr::Symbol(s) => s.clone(),
        Expr::Nil => "nil".to_string(),
        Expr::Bool(b) => b.to_string(),
        _ => return None,
    })
}

/// The binding form a pattern was read from (for `macroexpand` output).
pub fn pattern_to_form(pattern: &Pattern) -> Expr {
    match pattern {
        Pattern::Symbol(name) => Expr::Symbol(name.clone()),
        Pattern::Ignore => Expr::Symbol("_".to_string()),
        Pattern::Vector { elements, rest, as_binding } => {
            let mut items: Vec<Expr> = elements.iter().map(pattern_to_form).collect();
            if let Some(rest) = rest {
                items.push(Expr::Symbol("&".to_string()));
                items.push(pattern_to_form(rest));
            }
            if let Some(name) = as_binding {
                items.push(Expr::Keyword("as".to_string()));
                items.push(Expr::Symbol(name.clone()));
            }
            Expr::Vector(items)
        }
        Pattern::Map { bindings, defaults, as_binding } => {
            let mut entries: Vec<(Expr, Expr)> = bindings
                .iter()
                .map(|(pattern, key)| (pattern_to_form(pattern), key.clone()))
                .collect();
            if !defaults.is_empty() {
                let pairs = defaults
                    .iter()
                    .map(|(name, value)| (Expr::Symbol(name.clone()), value.clone()))
                    .collect();
                entries.push((Expr::Keyword("or".to_string()), Expr::Map(pairs)));
            }
            if let Some(name) = as_binding {
                entries.push((Expr::Keyword("as".to_string()), Expr::Symbol(name.clone())));
            }
            Expr::Map(entries)
        }
    }
}

/// Every local a pattern binds, in binding order.
pub fn pattern_names(pattern: &Pattern) -> Vec<String> {
    fn collect(pattern: &Pattern, out: &mut Vec<String>) {
        match pattern {
            Pattern::Symbol(name) => out.push(name.clone()),
            Pattern::Ignore => {}
            Pattern::Vector { elements, rest, as_binding } => {
                for element in elements {
                    collect(element, out);
                }
                if let Some(rest) = rest {
                    collect(rest, out);
                }
                out.extend(as_binding.iter().cloned());
            }
            Pattern::Map { bindings, as_binding, .. } => {
                for (pattern, _) in bindings {
                    collect(pattern, out);
                }
                out.extend(as_binding.iter().cloned());
            }
        }
    }
    let mut names = Vec::new();
    collect(pattern, &mut names);
    names
}

fn is_simple(pattern: &Pattern) -> bool {
    matches!(pattern, Pattern::Symbol(_) | Pattern::Ignore)
}

// ---------------------------------------------------------------------------
// Lowering

static NEXT_LOCAL: AtomicUsize = AtomicUsize::new(1);

fn fresh(prefix: &str) -> String {
    format!("{prefix}__{}", NEXT_LOCAL.fetch_add(1, Ordering::Relaxed))
}

fn core_call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Call { func: format!("clorus.core/{name}"), args }
}

/// Plain bindings that destructure `value` (already a local or a value
/// expression) by `pattern`, in Clojure's evaluation order.
fn expand_pattern(pattern: &Pattern, value: Expr, out: &mut Vec<(Pattern, Box<Expr>)>) {
    match pattern {
        Pattern::Symbol(_) | Pattern::Ignore => out.push((pattern.clone(), Box::new(value))),
        Pattern::Vector { elements, rest, as_binding } => {
            let local = fresh("vec");
            out.push((Pattern::Symbol(local.clone()), Box::new(value)));
            if let Some(name) = as_binding {
                out.push((Pattern::Symbol(name.clone()), Box::new(Expr::Symbol(local.clone()))));
            }
            for (index, element) in elements.iter().enumerate() {
                let nth = core_call(
                    "nth",
                    vec![Expr::Symbol(local.clone()), Expr::Long(index as i64), Expr::Nil],
                );
                expand_pattern(element, nth, out);
            }
            if let Some(rest) = rest {
                let tail = core_call(
                    "nthnext",
                    vec![Expr::Symbol(local.clone()), Expr::Long(elements.len() as i64)],
                );
                expand_pattern(rest, tail, out);
            }
        }
        Pattern::Map { bindings, defaults, as_binding } => {
            let local = fresh("map");
            out.push((Pattern::Symbol(local.clone()), Box::new(value)));
            if let Some(name) = as_binding {
                out.push((Pattern::Symbol(name.clone()), Box::new(Expr::Symbol(local.clone()))));
            }
            for (target, key) in bindings {
                let mut args = vec![Expr::Symbol(local.clone()), key.clone()];
                if let Pattern::Symbol(name) = target {
                    if let Some((_, default)) = defaults.iter().find(|(local, _)| local == name) {
                        args.push(default.clone());
                    }
                }
                expand_pattern(target, core_call("get", args), out);
            }
        }
    }
}

/// Bindings with every pattern expanded to symbol bindings.
fn lower_bindings(bindings: Vec<(Pattern, Box<Expr>)>) -> Vec<(Pattern, Box<Expr>)> {
    let mut out = Vec::new();
    for (pattern, init) in bindings {
        let init = lower(*init);
        if is_simple(&pattern) {
            out.push((pattern, Box::new(init)));
        } else {
            let mut expanded = Vec::new();
            expand_pattern(&pattern, init, &mut expanded);
            // Default values may themselves contain destructuring forms.
            for (pattern, init) in expanded {
                out.push((pattern, Box::new(lower(*init))));
            }
        }
    }
    out
}

/// Replace pattern parameters with fresh locals and destructure them at the
/// start of the body. `recur` still targets the parameters, as in Clojure.
fn lower_params(params: Vec<Pattern>, body: Expr) -> (Vec<Pattern>, Box<Expr>) {
    let mut simple = Vec::with_capacity(params.len());
    let mut destructure = Vec::new();
    for pattern in params {
        if is_simple(&pattern) {
            simple.push(pattern);
        } else {
            let local = fresh("p");
            destructure.push((pattern, Box::new(Expr::Symbol(local.clone()))));
            simple.push(Pattern::Symbol(local));
        }
    }
    let body = if destructure.is_empty() {
        lower(body)
    } else {
        Expr::Let { bindings: lower_bindings(destructure), body: Box::new(lower(body)) }
    };
    (simple, Box::new(body))
}

fn lower_arity(arity: FunctionArity) -> FunctionArity {
    let (params, body) = lower_params(arity.params, *arity.body);
    FunctionArity { params, rest_param: arity.rest_param, body }
}

fn lower_method(method: ProtocolMethodImpl) -> ProtocolMethodImpl {
    let (params, body) = lower_params(method.params, *method.body);
    ProtocolMethodImpl { name: method.name, params, body }
}

fn lower_box(expr: Box<Expr>) -> Box<Expr> {
    Box::new(lower(*expr))
}

fn lower_all(exprs: Vec<Expr>) -> Vec<Expr> {
    exprs.into_iter().map(lower).collect()
}

fn lower_meta(meta: Option<Vec<(Expr, Expr)>>) -> Option<Vec<(Expr, Expr)>> {
    meta.map(|pairs| pairs.into_iter().map(|(k, v)| (lower(k), lower(v))).collect())
}

/// Rewrite every destructuring pattern in `expr` into symbol bindings.
///
/// The match is exhaustive on purpose: a new expression form must decide
/// here how its children are lowered.
pub fn lower(expr: Expr) -> Expr {
    match expr {
        Expr::Long(_)
        | Expr::Double(_)
        | Expr::String(_)
        | Expr::Char(_)
        | Expr::Symbol(_)
        | Expr::Keyword(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Declare { .. }
        | Expr::Var { .. }
        | Expr::Use { .. }
        | Expr::Ns { .. }
        | Expr::Require { .. }
        | Expr::Defprotocol { .. }
        // Quoted forms are data, not code.
        | Expr::Quote { .. } => expr,

        Expr::SyntaxQuote { expr } => Expr::SyntaxQuote { expr: Box::new(lower_unquoted(*expr)) },
        Expr::Unquote { expr } => Expr::Unquote { expr: lower_box(expr) },
        Expr::UnquoteSplicing { expr } => Expr::UnquoteSplicing { expr: lower_box(expr) },

        Expr::List(items) => Expr::List(lower_all(items)),
        Expr::Vector(items) => Expr::Vector(lower_all(items)),
        Expr::Set(items) => Expr::Set(lower_all(items)),
        Expr::Map(entries) => {
            Expr::Map(entries.into_iter().map(|(k, v)| (lower(k), lower(v))).collect())
        }

        Expr::Let { bindings, body } => {
            Expr::Let { bindings: lower_bindings(bindings), body: lower_box(body) }
        }

        Expr::Loop { bindings, body } => {
            if bindings.iter().all(|(pattern, _)| is_simple(pattern)) {
                return Expr::Loop {
                    bindings: bindings.into_iter().map(|(p, init)| (p, lower_box(init))).collect(),
                    body: lower_box(body),
                };
            }
            // As Clojure's `loop`: bind each pattern's value to a local
            // first (later inits may use earlier destructured names), loop
            // over those locals, and destructure again on every iteration.
            let mut outer = Vec::new();
            let mut loop_bindings = Vec::new();
            let mut inner = Vec::new();
            for (pattern, init) in bindings {
                if is_simple(&pattern) {
                    let name = match &pattern {
                        Pattern::Symbol(name) => name.clone(),
                        _ => fresh("ignored"),
                    };
                    outer.push((Pattern::Symbol(name.clone()), init));
                    loop_bindings.push((Pattern::Symbol(name.clone()), Box::new(Expr::Symbol(name))));
                } else {
                    let local = fresh("loop");
                    outer.push((Pattern::Symbol(local.clone()), init));
                    outer.push((pattern.clone(), Box::new(Expr::Symbol(local.clone()))));
                    loop_bindings
                        .push((Pattern::Symbol(local.clone()), Box::new(Expr::Symbol(local.clone()))));
                    inner.push((pattern, Box::new(Expr::Symbol(local))));
                }
            }
            lower(Expr::Let {
                bindings: outer,
                body: Box::new(Expr::Loop {
                    bindings: loop_bindings,
                    body: Box::new(Expr::Let { bindings: inner, body }),
                }),
            })
        }

        Expr::Letfn { bindings, body } => Expr::Letfn {
            bindings: bindings
                .into_iter()
                .map(|(name, params, rest, fn_body)| {
                    let (params, fn_body) = lower_params(params, *fn_body);
                    (name, params, rest, fn_body)
                })
                .collect(),
            body: lower_box(body),
        },

        Expr::Def { name, value, metadata } => {
            Expr::Def { name, value: lower_box(value), metadata: lower_meta(metadata) }
        }
        Expr::Defn { name, params, rest_param, body, metadata } => {
            let (params, body) = lower_params(params, *body);
            Expr::Defn { name, params, rest_param, body, metadata: lower_meta(metadata) }
        }
        Expr::DefnMulti { name, arities, metadata } => Expr::DefnMulti {
            name,
            arities: arities.into_iter().map(lower_arity).collect(),
            metadata: lower_meta(metadata),
        },
        Expr::Fn { params, rest_param, body } => {
            let (params, body) = lower_params(params, *body);
            Expr::Fn { params, rest_param, body }
        }
        Expr::FnMulti { arities } => {
            Expr::FnMulti { arities: arities.into_iter().map(lower_arity).collect() }
        }
        Expr::Defmethod { name, dispatch_value, params, body } => {
            let (params, body) = lower_params(params, *body);
            Expr::Defmethod { name, dispatch_value: lower_box(dispatch_value), params, body }
        }
        Expr::Defrecord { name, fields, protocols } => Expr::Defrecord {
            name,
            fields,
            protocols: protocols
                .into_iter()
                .map(|(protocol, methods)| (protocol, methods.into_iter().map(lower_method).collect()))
                .collect(),
        },
        Expr::Deftype { name, fields, protocols } => Expr::Deftype {
            name,
            fields,
            protocols: protocols
                .into_iter()
                .map(|(protocol, methods)| (protocol, methods.into_iter().map(lower_method).collect()))
                .collect(),
        },
        Expr::ExtendType { type_name, protocol_name, methods } => Expr::ExtendType {
            type_name,
            protocol_name,
            methods: methods.into_iter().map(lower_method).collect(),
        },
        // Macro bodies run in the expander, which has finished by now.
        Expr::Defmacro { .. } => expr,

        Expr::Call { func, args } => Expr::Call { func, args: lower_all(args) },
        Expr::If { condition, then_branch, else_branch } => Expr::If {
            condition: lower_box(condition),
            then_branch: lower_box(then_branch),
            else_branch: lower_box(else_branch),
        },
        Expr::Do { exprs } => Expr::Do { exprs: lower_all(exprs) },
        Expr::Dosync { exprs } => Expr::Dosync { exprs: lower_all(exprs) },
        Expr::Recur { args } => Expr::Recur { args: lower_all(args) },
        Expr::Deref { expr } => Expr::Deref { expr: lower_box(expr) },
        Expr::Throw { expr } => Expr::Throw { expr: lower_box(expr) },
        Expr::SetBang { target, value } => Expr::SetBang { target, value: lower_box(value) },
        Expr::Binding { bindings, body } => Expr::Binding {
            bindings: bindings.into_iter().map(|(name, init)| (name, lower_box(init))).collect(),
            body: lower_box(body),
        },
        Expr::Defmulti { name, dispatch_fn, metadata } => Expr::Defmulti {
            name,
            dispatch_fn: lower_box(dispatch_fn),
            metadata: lower_meta(metadata),
        },
        Expr::PreferMethod { name, preferred_dispatch, over_dispatch } => Expr::PreferMethod {
            name,
            preferred_dispatch: lower_box(preferred_dispatch),
            over_dispatch: lower_box(over_dispatch),
        },
        Expr::RemoveMethod { name, dispatch_value } => {
            Expr::RemoveMethod { name, dispatch_value: lower_box(dispatch_value) }
        }
        Expr::Try { body, catch_clauses, finally_block } => Expr::Try {
            body: lower_box(body),
            catch_clauses: catch_clauses
                .into_iter()
                .map(|clause| CatchClause {
                    exception_type: clause.exception_type,
                    binding: clause.binding,
                    handler: lower_box(clause.handler),
                })
                .collect(),
            finally_block: finally_block.map(lower_box),
        },
    }
}

/// Inside a syntax-quote only unquoted parts are code.
fn lower_unquoted(expr: Expr) -> Expr {
    match expr {
        Expr::Unquote { expr } => Expr::Unquote { expr: lower_box(expr) },
        Expr::UnquoteSplicing { expr } => Expr::UnquoteSplicing { expr: lower_box(expr) },
        Expr::List(items) => Expr::List(items.into_iter().map(lower_unquoted).collect()),
        Expr::Vector(items) => Expr::Vector(items.into_iter().map(lower_unquoted).collect()),
        Expr::Set(items) => Expr::Set(items.into_iter().map(lower_unquoted).collect()),
        Expr::Map(entries) => Expr::Map(
            entries.into_iter().map(|(k, v)| (lower_unquoted(k), lower_unquoted(v))).collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_str;

    fn pattern(source: &str) -> Pattern {
        let forms = parse_str(source).unwrap();
        pattern_from_form(&forms[0]).unwrap()
    }

    #[test]
    fn reads_every_map_directive() {
        let Pattern::Map { bindings, defaults, as_binding } =
            pattern("{:keys [a ns/b] :strs [c] :syms [d] :x/keys [e] f :f :or {a 1} :as m}")
        else {
            panic!("expected a map pattern");
        };
        let keys: Vec<_> = bindings.iter().map(|(p, k)| (pattern_names(p), k.clone())).collect();
        assert_eq!(
            keys,
            vec![
                (vec!["a".to_string()], Expr::Keyword("a".into())),
                (vec!["b".to_string()], Expr::Keyword("ns/b".into())),
                (vec!["c".to_string()], Expr::String("c".into())),
                (vec!["d".to_string()], Expr::Quote { expr: Box::new(Expr::Symbol("d".into())) }),
                (vec!["e".to_string()], Expr::Keyword("x/e".into())),
                (vec!["f".to_string()], Expr::Keyword("f".into())),
            ]
        );
        assert_eq!(defaults, vec![("a".to_string(), Expr::Long(1))]);
        assert_eq!(as_binding.as_deref(), Some("m"));
    }

    #[test]
    fn reads_nested_vector_rest_patterns() {
        let Pattern::Vector { elements, rest, as_binding } = pattern("[a [b c] & {:keys [d]} :as all]")
        else {
            panic!("expected a vector pattern");
        };
        assert_eq!(elements.len(), 2);
        assert!(matches!(rest.as_deref(), Some(Pattern::Map { .. })));
        assert_eq!(as_binding.as_deref(), Some("all"));
    }

    #[test]
    fn rejects_malformed_forms() {
        for source in ["[a & b c]", "[a :as]", "{:keys x}", "{:or [a 1]}", "[ns/a]"] {
            let forms = parse_str(source).unwrap();
            assert!(pattern_from_form(&forms[0]).is_err(), "{source} should be rejected");
        }
    }

    #[test]
    fn lowering_leaves_only_symbol_patterns() {
        let forms = parse_str(
            "(fn [[a {:keys [b] :or {b 2}}] & more]
               (loop [[x & xs] more acc a] (if x (recur xs (+ acc x)) [acc b])))",
        )
        .unwrap();
        fn only_symbols(expr: &Expr) -> bool {
            match expr {
                Expr::Fn { params, body, .. } => params.iter().all(is_simple) && only_symbols(body),
                Expr::Let { bindings, body } | Expr::Loop { bindings, body } => {
                    bindings.iter().all(|(p, init)| is_simple(p) && only_symbols(init))
                        && only_symbols(body)
                }
                Expr::If { condition, then_branch, else_branch } => {
                    only_symbols(condition) && only_symbols(then_branch) && only_symbols(else_branch)
                }
                Expr::Call { args, .. } | Expr::Recur { args } => args.iter().all(only_symbols),
                Expr::Vector(items) => items.iter().all(only_symbols),
                _ => true,
            }
        }
        assert!(only_symbols(&lower(forms[0].clone())));
    }
}

