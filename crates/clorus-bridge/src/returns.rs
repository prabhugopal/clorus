//! Closures whose value is of a Rust type. Where the program's code says
//! what a closure it passes to Rust returns, the bridge tries the closure
//! returning a value of that type, converted, copied or taken from the
//! Clorus function's value (see `clorus_interop::called_like!`):
//!
//! - `(fn [_] (Hello. "x"))` returns a value of the program's `Hello`,
//!   which implements `gpui::Render`: the reify the bridge implements the
//!   trait with;
//! - `(fn [w cx] (.new cx f))` returns what that call returns, once it is
//!   settled;
//! - `(fn ^Div [cx] ...)` returns the Rust type its hint names.
//!
//! A generic type only the closure's value settles is then `rustc`'s to
//! infer, as it infers one from a Rust closure's body: `V` of gpui's
//! `open_window`, whose closure returns an `Entity<V>`.

use super::*;

/// What follows a closure's number of parameters for one returning a value
/// of the type of the expression that follows (`<closure>:1:like:...`).
pub(super) const RETURNING_LIKE: &str = ":like:";

/// Whether `ty`, a way an argument is passed, is a closure returning a
/// value of a type the program's code says (see `ways`).
pub(super) fn says_its_value(ty: &str) -> bool {
    ty.starts_with(CLOSURE) && ty.contains(RETURNING_LIKE)
}

/// The closure calling `function` with `params` parameters and returning
/// its value as a value of the type of `expr` (never run).
pub(super) fn closure(function: &str, params: usize, expr: &str) -> String {
    let params: Vec<String> = (1..=params).map(|i| format!("x{i}")).collect();
    let passed: String = params.iter().map(|p| format!(", {p}")).collect();
    format!(
        "{{ let function: clorus_interop::Function = {function}; move |{}| {{ \
         clorus_interop::called_like!(|| clorus_interop::returned_type!({expr}); function{passed}) }} }}",
        params.join(", ")
    )
}

/// The ways each closure among `call`'s arguments that says what it
/// returns is passed, by argument: returning a value like each expression
/// `exprs` gives of what it returns, in its box or behind its reference as
/// `wrapped` says (see `closure_wrapper`). None for one whose value is not
/// known yet.
pub(super) fn ways(
    call: &clorus::RustCall,
    wrapped: &BTreeMap<usize, &'static str>,
    exprs: impl Fn(&clorus::Returned) -> Vec<String>,
) -> BTreeMap<usize, Vec<String>> {
    let mut ways = BTreeMap::new();
    for closure in &call.returns {
        let shape = match wrapped.get(&closure.arg) {
            Some(wrapper) => format!("{CLOSURE}{wrapper}:{}", closure.params),
            None => format!("{CLOSURE}{}", closure.params),
        };
        let of: Vec<String> = exprs(&closure.returned).into_iter().map(|expr| format!("{shape}{RETURNING_LIKE}{expr}")).collect();
        if !of.is_empty() {
            ways.insert(closure.arg, of);
        }
    }
    ways
}

/// Those among `accepted` types, by argument: what `ways` was when they
/// were accepted.
pub(super) fn among(open: &[usize], accepted: &[Vec<String>]) -> BTreeMap<usize, Vec<String>> {
    let mut ways: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for types in accepted {
        for (at, ty) in types.iter().enumerate().take(open.len()) {
            if says_its_value(ty) {
                let of = ways.entry(open[at]).or_default();
                if !of.contains(ty) {
                    of.push(ty.clone());
                }
            }
        }
    }
    ways
}

impl BridgeHost {
    /// Expressions of the types a closure's value may be, as `returned`
    /// says (never run): for a call's value, one per way it is settled.
    pub(super) fn returned_exprs(&self, returned: &clorus::Returned) -> Vec<String> {
        match returned {
            clorus::Returned::Type(ty) => vec![format!("clorus_interop::never::<{ty}>()")],
            clorus::Returned::Reified(symbols) => {
                let settled: BTreeSet<&str> = self.settled_reifies().into_iter().map(|(call, _)| call.symbol.as_str()).collect();
                symbols
                    .iter()
                    .filter(|symbol| settled.contains(symbol.as_str()))
                    .map(|symbol| format!("clorus_interop::never::<crate::{symbol}::Reified>()"))
                    .collect()
            }
            clorus::Returned::Call(symbol) => match self.calls.get(symbol) {
                Some(call) if call.is_method() => self.methods.value_exprs(call),
                Some(_) => self
                    .function_calls()
                    .into_iter()
                    .filter(|(call, _, _)| &call.symbol == symbol)
                    .flat_map(|(call, open, all_types)| {
                        all_types
                            .into_iter()
                            .map(|types| settled_call(&open, &types, format!("{}({})", call.target(), typed_arguments(call.arity, &open, &types).join(", "))))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
                None => Vec::new(),
            },
        }
    }
}

/// Whether a closure of `call` returns the value of a call among
/// `settling`, those not settled yet: `call` is settled after them, as its
/// closures' types are known then.
pub(super) fn awaits(call: &clorus::RustCall, settling: &BTreeSet<String>) -> bool {
    call.returns.iter().any(|closure| matches!(&closure.returned, clorus::Returned::Call(symbol) if symbol != &call.symbol && settling.contains(symbol)))
}

/// The calls among `calls` whose closures return what one of `settling`
/// returns, or what one of those does, and so on, `settling`'s own
/// included: settled again whole after them, as what they return may have
/// changed (gpui's `open_window`, whose closure returns `.new`'s value:
/// `.new` probed again finds the view's `Entity`).
pub(super) fn dependents<'c>(calls: impl Iterator<Item = &'c clorus::RustCall> + Clone, settling: &BTreeSet<String>) -> BTreeSet<String> {
    let mut reached = settling.clone();
    let mut dependent = BTreeSet::new();
    loop {
        let more: Vec<String> = calls
            .clone()
            .filter(|call| !dependent.contains(&call.symbol) && awaits(call, &reached))
            .map(|call| call.symbol.clone())
            .collect();
        if more.is_empty() {
            return dependent;
        }
        reached.extend(more.iter().cloned());
        dependent.extend(more);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_returning_what_a_call_settled_again_returns_is_settled_again_too() {
        let mut new = returning(1, 1, clorus::Returned::Type("gpui::Div".to_string()));
        new.symbol = "new".to_string();
        let mut open = returning(2, 2, clorus::Returned::Call("new".to_string()));
        open.symbol = "open".to_string();
        let mut outer = returning(1, 1, clorus::Returned::Call("open".to_string()));
        outer.symbol = "outer".to_string();
        let mut other = returning(1, 1, clorus::Returned::Call("elsewhere".to_string()));
        other.symbol = "other".to_string();
        let calls = [new, open, outer, other];
        let settling = BTreeSet::from(["new".to_string()]);
        assert_eq!(dependents(calls.iter(), &settling), BTreeSet::from(["open".to_string(), "outer".to_string()]));
        assert!(dependents(calls.iter(), &BTreeSet::from(["other".to_string()])).is_empty());
        // One settled again for the types found since, and dependent too,
        // is settled again whole.
        let both = BTreeSet::from(["new".to_string(), "open".to_string()]);
        assert_eq!(dependents(calls.iter(), &both), BTreeSet::from(["open".to_string(), "outer".to_string()]));
    }

    fn returning(arg: usize, params: usize, returned: clorus::Returned) -> clorus::RustCall {
        clorus::RustCall::method("new", 1).returning(vec![clorus::ClosureReturn { arg, params, returned }])
    }

    #[test]
    fn a_closure_saying_what_it_returns_is_passed_returning_it() {
        let call = returning(1, 1, clorus::Returned::Type("gpui::Div".to_string()));
        let exprs = |returned: &clorus::Returned| match returned {
            clorus::Returned::Type(ty) => vec![format!("clorus_interop::never::<{ty}>()")],
            _ => Vec::new(),
        };
        let ways = ways(&call, &BTreeMap::new(), exprs);
        assert_eq!(ways[&1], vec!["<closure>:1:like:clorus_interop::never::<gpui::Div>()".to_string()]);
        // In a box, for a parameter taking one so.
        let boxed = super::ways(&call, &BTreeMap::from([(1, "box")]), exprs);
        assert_eq!(boxed[&1], vec!["<closure>:box:1:like:clorus_interop::never::<gpui::Div>()".to_string()]);
        // Found again among the accepted types, for the call's adapter.
        assert_eq!(among(&[1], &[boxed[&1].clone()]), boxed);
        // A closure whose value is not known yet has no such way.
        assert!(super::ways(&call, &BTreeMap::new(), |_| Vec::new()).is_empty());
    }

    #[test]
    fn the_closure_converts_its_value_to_the_type() {
        let source = closure("f", 2, "geo::origin()");
        assert!(source.contains("move |x1, x2|"), "{source}");
        assert!(source.contains("called_like!(|| clorus_interop::returned_type!(geo::origin()); function, x1, x2)"), "{source}");
    }

    #[test]
    fn a_call_returning_another_calls_value_waits_for_it() {
        let call = returning(1, 2, clorus::Returned::Call("clorus_rm_inner".to_string()));
        assert!(awaits(&call, &BTreeSet::from(["clorus_rm_inner".to_string()])));
        assert!(!awaits(&call, &BTreeSet::new()));
        // A call of its own has its own name and adapter.
        assert_ne!(call.symbol, clorus::RustCall::method("new", 1).symbol);
        assert!(call.method.as_deref().is_some_and(|m| m.starts_with("new#")), "{:?}", call.method);
        assert_eq!(call.method_name(), Some("new"));
    }
}
