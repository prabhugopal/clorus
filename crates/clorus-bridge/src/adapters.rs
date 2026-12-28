//! The adapters' Rust source: one function per kind of call, converting its
//! arguments and result through `clorus-interop`.

use crate::*;

/// The call expression an adapter makes, arguments in `open` given `types`.
pub(crate) fn call_expression<S: AsRef<str>>(call: &clorus::RustCall, open: &[usize], types: &[S]) -> String {
    let args = with_hints(call, open, arguments(&call.path, call.arity, open, types), false);
    let returning = if call.in_call { Returning::InCall } else { Returning::Kept };
    returning.returned(&settled_call(open, types, format!("{}({})", call.target(), args.join(", "))), call.tuple)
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
        // One arm for each kind of value and guard (a reify's, a
        // collection's items'); none after an arm of its kinds without a
        // guard, which takes all their values.
        let guards = guards_of(&types, open);
        let covered = |arm: &Arm| arm.kinds == kinds && (arm.guards.is_empty() || arm.guards == guards);
        if accepted.contains(&name) && !arms.iter().any(covered) {
            arms.push(Arm { kinds, expression: call_expression(call, open, &types), types: types.clone(), guards });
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

/// An adapter for `call` that raises `message` when called: what a call
/// no way passes is while the bridge may still find more of the program's
/// types to pass it (see `Resolved::refused`), so the bridge builds.
pub(crate) fn refusing_adapter(call: &clorus::RustCall, message: &str) -> String {
    format!(
        "/// `{path}`, called with {arity} argument{s}: no way passes its arguments yet.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn {symbol}({params}) -> clorus_interop::RawValue {{\n    \
         {forward}clorus_interop::call(|| Err(clorus_interop::Error::new(clorus_interop::ErrorKind::IllegalArgument, {message:?})))\n}}\n",
        forward = forwarding(call),
        path = call.path,
        arity = call.arity,
        s = if call.arity == 1 { "" } else { "s" },
        symbol = call.symbol,
        params = parameters(call),
    )
}

/// An arm of a dispatching adapter: the kinds of value its open arguments
/// are, the types they are passed as, and the call passing them.
pub(crate) struct Arm<'k> {
    pub(crate) kinds: Vec<&'k str>,
    pub(crate) types: Vec<String>,
    pub(crate) expression: String,
    /// What else its values must be (see `guards_of`).
    pub(crate) guards: Vec<String>,
}

impl<'k> Arm<'k> {
    pub(crate) fn new(kinds: Vec<&'k str>, types: Vec<String>, expression: String, open: &[usize]) -> Self {
        let guards = guards_of(&types, open);
        Arm { kinds, types, expression, guards }
    }
}

/// What the `open` arguments passed as `types` must be beyond their kinds:
/// a reify of the way's trait, a handle like the way's, a collection of the
/// way's items.
pub(crate) fn guards_of(types: &[String], open: &[usize]) -> Vec<String> {
    types
        .iter()
        .zip(open)
        .filter_map(|(ty, i)| traits::guard(ty, *i).or_else(|| like_guard(ty, *i)).or_else(|| collection_guard(ty, *i)))
        .collect()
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
            .map(|k| if [ANY_KIND, CALLABLE.0, traits::REIFIED.0, COLLECTED].contains(k) { "_".to_string() } else { format!("clorus_interop::Kind::{k}") })
            .collect();
        // A reify's arm takes its reify's values alone.
        let guard = if arm.guards.is_empty() { String::new() } else { format!(" if {}", arm.guards.join(" && ")) };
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
                    .or_else(|| traits::described(&arm.types[at]))
                    .or_else(|| collection_described(&arm.types[at]));
                let Some(described) = described else { continue };
                if !names.contains(&described) {
                    names.push(described);
                }
            }
            format!("argument {i} must be {}", grouped(&names))
        })
        .collect();
    body.push_str(&format!(
        "            _ => Err(clorus_interop::Error::new(clorus_interop::ErrorKind::Cast, {:?})),\n",
        format!("{callee}: {}", wanted.join("; "))
    ));
    format!("{{\n        match ({},) {{\n{body}        }}\n    }}", scrutinee.join(", "))
}

/// What an argument may be, said once for the collections among them: `a
/// string or a collection of integers, doubles or strings`.
pub(crate) fn grouped(names: &[String]) -> String {
    const COLLECTION: &str = "a collection of ";
    let items: Vec<&str> = names.iter().filter_map(|n| n.strip_prefix(COLLECTION)).collect();
    let mut said: Vec<String> = names.iter().filter(|n| !n.starts_with(COLLECTION)).cloned().collect();
    match items.as_slice() {
        [] => {}
        [one] => said.push(format!("{COLLECTION}{one}")),
        [rest @ .., last] => said.push(format!("{COLLECTION}{} or {last}", rest.join(", "))),
    }
    said.join(" or ")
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
         {forward}clorus_interop::call(|| {{\n        #[allow(unused_imports)]\n        use {root}::*;\n        {returned}\n    }})\n}}\n",
        returned = Returning::Kept.returned(&expression, call.tuple),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_an_argument_may_be_are_said_once() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(grouped(&names(&["a string", "an integer"])), "a string or an integer");
        assert_eq!(grouped(&names(&["a string", "a collection of integers"])), "a string or a collection of integers");
        assert_eq!(
            grouped(&names(&["a collection of reifies of geo::Shape", "a string", "a collection of integers", "a collection of doubles"])),
            "a string or a collection of reifies of geo::Shape, integers or doubles"
        );
    }
}
