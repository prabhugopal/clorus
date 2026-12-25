//! The adapters' Rust source: one function per kind of call, converting its
//! arguments and result through `clorus-interop`.

use crate::*;

/// The call expression an adapter makes, arguments in `open` given `types`.
pub(crate) fn call_expression<S: AsRef<str>>(call: &clorus::RustCall, open: &[usize], types: &[S]) -> String {
    let args = with_hints(call, open, arguments(&call.path, call.arity, open, types), false);
    format!("clorus_interop::returned!({})", settled_call(open, types, format!("{}({})", call.target(), args.join(", "))))
}

pub(crate) fn parameters(call: &clorus::RustCall) -> String {
    (1..=call.arity).map(|i| format!("a{i}: clorus_interop::RawValue")).collect::<Vec<_>>().join(", ")
}

/// An adapter's first statement: its call forwarded to the newest bridge
/// library's adapter of the same name, when one was loaded after this one
/// (see `clorus_interop::newer`).
pub(crate) fn forwarding(call: &clorus::RustCall) -> String {
    let args: String = (1..=call.arity).map(|i| format!(", a{i}")).collect();
    format!("clorus_interop::forward!(\"{}\"{args});\n    ", call.symbol)
}

/// The adapter for `call` whose `open` arguments are generic, from the
/// probes `accepted` kept: it passes each such argument as the first type
/// its kind of value can be that the function accepts, and refuses any
/// other kind of value. None when no kind of value is accepted.
pub(crate) fn dispatching_adapter(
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
pub(crate) struct Arm<'k> {
    pub(crate) kinds: Vec<&'k str>,
    pub(crate) types: Vec<String>,
    pub(crate) expression: String,
}

/// The reifies among a combination's types.
pub(crate) fn reifies_of(types: &[String]) -> Vec<&String> {
    types.iter().filter(|ty| traits::is_way(ty)).collect()
}

/// A call's body that passes each `open` argument as the first type its
/// kind of value can be that the callee accepts (`arms`), and refuses any
/// other kind of value, naming `callee`.
pub(crate) fn dispatching_body(callee: &str, open: &[usize], arms: &[Arm]) -> String {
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
pub(crate) fn typed_adapter_source(call: &clorus::RustCall, item: &interface::Item) -> String {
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
pub(crate) fn probe_source<S: AsRef<str>>(name: &str, call: &clorus::RustCall, open: &[usize], types: &[S]) -> String {
    format!(
        "#[allow(dead_code, unused)]\nunsafe fn {name}({params}) -> clorus_interop::RawValue {{\n    \
         clorus_interop::call(|| {expression})\n}}\n",
        params = parameters(call),
        expression = call_expression(call, open, types),
    )
}
