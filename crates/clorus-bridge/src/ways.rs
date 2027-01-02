//! The ways an argument can be passed to Rust (copied, as data, taken,
//! lent, as a closure or a reify), as one table, and the probes that ask
//! `rustc` which one a call takes.

use crate::*;

/// How a call's open arguments may be passed: those in `copied` as copies,
/// the rest as `PASSED_AS` says, as the program's reifies (`reified`, the
/// ways `traits::ways` gives), as the types `rustc` named (`named`) and as
/// closures, wrapped as `wrapped` says; with `data` (the crates use serde),
/// also as their Clorus data.
#[derive(Debug, Default, Clone)]
pub(crate) struct Passing {
    pub(crate) copied: BTreeSet<usize>,
    /// Arguments passed as a `&'static str` (see `Rejected::statics`).
    pub(crate) statics: BTreeSet<usize>,
    pub(crate) named: Vec<String>,
    pub(crate) reified: Vec<String>,
    pub(crate) data: bool,
    pub(crate) wrapped: BTreeMap<usize, &'static str>,
    /// The program's handle types, by an expression of each (see `LIKE`).
    pub(crate) likes: Vec<String>,
    /// For arguments the code says are what a Rust call returned, by
    /// argument: the types of handle that call returns, as `likes` names
    /// them (see `clorus::RETURNED_KIND`).
    pub(crate) likes_at: BTreeMap<usize, Vec<String>>,
    /// For closures whose code says what they return, by argument: the
    /// ways of passing each returning that (see `returns`), tried before
    /// the others.
    pub(crate) returns: BTreeMap<usize, Vec<String>>,
    /// The kinds of value the code says arguments are, by argument (see
    /// `clorus::RustCall::known`): passed only in the ways of that kind.
    pub(crate) known: BTreeMap<usize, String>,
    /// Whether a collection is also passed as a `Vec` of each other type
    /// its items are (`COLLECTED_ALSO`): for a call no first way settles
    /// (see `Rejected::more_collections`).
    pub(crate) more_collections: bool,
}

/// The Rust types a Clorus value of each kind can be passed as, to a
/// parameter whose type is generic, in the order they are tried: the
/// first that the parameter accepts is the one passed.
pub(crate) const PASSED_AS: &[(&str, &str, &[&str])] = &[
    ("String", "a string", &["&str", "String"]),
    ("Long", "an integer", &["i64", "u64", "i32", "u32", "usize"]),
    ("Double", "a double", &["f64", "f32"]),
    ("Bool", "a boolean", &["bool"]),
];

/// The kind of value a collection way takes: a vector, list, seq or set,
/// told by its guard (see `collection_guard`) from collections of other
/// items.
pub(crate) const COLLECTED: &str = "Collected";

/// The types a collection is passed as to a generic parameter (`zip`'s
/// `IntoIterator`): a `Vec` of its items' type, by the kind its items are
/// and how an error names them; its items' type the first an item alone
/// is passed as (`PASSED_AS`).
pub(crate) const COLLECTED_AS: &[(&str, &str, &str)] = &[
    ("Long", "integers", "Vec<i64>"),
    ("Double", "doubles", "Vec<f64>"),
    ("String", "strings", "Vec<String>"),
    ("Bool", "booleans", "Vec<bool>"),
];

/// The other types a collection is passed as, a `Vec` of each other type
/// an item alone is (candle's `Into<Shape>` takes a `Vec<usize>`, sha2's
/// `AsRef<[u8]>` a `Vec<u8>`, which a byte array is): tried only for a
/// call no way of `COLLECTED_AS` settles, so the calls they settle pay for
/// their probes and no other call does.
pub(crate) const COLLECTED_ALSO: &[(&str, &str, &str)] = &[
    ("Long", "integers", "Vec<u8>"),
    ("Long", "integers", "Vec<u64>"),
    ("Long", "integers", "Vec<i32>"),
    ("Long", "integers", "Vec<u32>"),
    ("Long", "integers", "Vec<usize>"),
    ("Double", "doubles", "Vec<f32>"),
];

fn collected(ty: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    COLLECTED_AS.iter().chain(COLLECTED_ALSO).find(|(_, _, as_ty)| *as_ty == ty)
}

/// Whether `ty` is one of the types tried only with more collections (see
/// `COLLECTED_ALSO`).
pub(crate) fn collected_also(ty: &str) -> bool {
    COLLECTED_ALSO.iter().any(|(_, _, as_ty)| *as_ty == ty)
}

/// Whether any of the `open` arguments may be a collection, passed as
/// `passing` says: a call that more collection types could settle. One
/// the code says another Rust call returned is a handle, not one.
pub(crate) fn takes_collections(open: &[usize], passing: &Passing) -> bool {
    let returned = |i: &usize| passing.known.get(i).is_some_and(|kind| kind.starts_with(clorus::RETURNED_KIND));
    open.iter().filter(|i| !returned(i)).any(|i| ways_at(*i, passing).iter().any(|(kind, _)| *kind == COLLECTED))
}

/// The guard of a collection way's arm: argument `i` is a collection whose
/// items are all of the way's kind (an empty one is of any).
pub(crate) fn collection_guard(ty: &str, i: usize) -> Option<String> {
    collected(ty).map(|(kind, _, _)| format!("clorus_interop::items_are(a{i}, clorus_interop::Kind::{kind})"))
}

/// How an error names what a collection way takes: `a collection of
/// integers`.
pub(crate) fn collection_described(ty: &str) -> Option<String> {
    collected(ty).map(|(_, items, _)| format!("a collection of {items}"))
}

/// The kind of value passed to a parameter taking a Rust type by value:
/// a handle, whose value is copied.
pub(crate) const COPIED: (&str, &str, &[&str]) = ("Handle", "a Rust value", &[BY_COPY]);

/// The "type" a handle is passed as to a parameter taking a value: a copy
/// of the value it holds (see `clorus_interop::cloned`).
pub(crate) const BY_COPY: &str = "<copy>";

/// The "type" a handle is passed as to a parameter taking a value that
/// cannot be copied (nor read from its data): the value itself, taken from
/// the handle, as a method taking `self` takes it (see
/// `clorus_interop::taken`).
pub(crate) const BY_TAKING: &str = "<taken>";

/// The "type" a handle is passed as to a generic parameter `rustc` named
/// a type for: a copy of the value, of that type (`<copy>:Point`).
pub(crate) const BY_COPY_OF: &str = "<copy>:";

/// The type a string is passed as to a parameter that takes a `&'static
/// str`: interned, so it lives as long as the program (see
/// `clorus_interop::interned`).
pub(crate) const STATIC_STR: &str = "&'static str";

/// The "type" a handle is passed as to a generic parameter for the types
/// the program's values have: its value, of the type of the expression
/// that follows (a candidate's: see `methods`), so an `Rgba` is given where
/// Rust takes `impl Into<Fill>`; a copy of it, or the value itself when its
/// type cannot be copied (see `clorus_interop::passed_like!`).
pub(crate) const LIKE: &str = "<like>:";

/// The argument made from a handle passed `LIKE` an expression: its arm
/// takes handles of that type alone (see `like_guard`).
pub(crate) fn like_argument(ty: &str, arg: &str) -> Option<String> {
    ty.strip_prefix(LIKE).map(|expr| format!("clorus_interop::passed_like!({arg}, || clorus_interop::returned_type!({expr}))?"))
}

/// Whether argument `i` is a handle of the type a `LIKE` way names.
pub(crate) fn like_guard(ty: &str, i: usize) -> Option<String> {
    ty.strip_prefix(LIKE).map(|expr| format!("clorus_interop::holds_like(a{i}, || clorus_interop::returned_type!({expr}))"))
}

/// The handle types `likes_at` names for the arguments at `open`, those
/// probed, in one list: what a call is probed with, so it is probed again
/// when those change (see `BridgeHost::add`). A call none of whose given
/// values is probed (`push` of a value of one type) never is.
pub(crate) fn sourced(likes_at: &BTreeMap<usize, Vec<String>>, open: &[usize]) -> Vec<String> {
    likes_at.iter().filter(|(i, _)| open.contains(i)).flat_map(|(_, likes)| likes.iter().cloned()).collect()
}

/// The `LIKE` ways among accepted types: the expressions they name.
pub(crate) fn likes_among(accepted: &[Vec<String>]) -> Vec<String> {
    let mut likes: Vec<String> = Vec::new();
    for expr in accepted.iter().flatten().filter_map(|ty| ty.strip_prefix(LIKE)) {
        if !likes.iter().any(|l| l == expr) {
            likes.push(expr.to_string());
        }
    }
    likes
}

/// How an adapter makes an argument: `ARG_NEW` followed by its number.
pub(crate) const ARG_NEW: &str = "clorus_interop::Arg::new(a";

/// The kind of value passed to a generic parameter taking a closure (`F:
/// Fn(i64) -> i64`): a function, or what Clojure calls as one. Its "types"
/// are closures of each number of parameters, `CLOSURE` and the number;
/// `rustc` keeps the one the function's bound takes.
pub(crate) const CALLABLE: (&str, &str) = (clorus::CALLABLE_KIND, "a function");

/// The "type" a function is passed as: a closure calling it, of the
/// number of parameters that follows.
pub(crate) const CLOSURE: &str = "<closure>:";

/// The most parameters a closure is tried with.
pub(crate) const MOST_CLOSURE_PARAMETERS: usize = 3;

/// The "type" a value is passed as to a parameter taking a type that is
/// `Deserialize` (a `Person`), when the crates use serde: one read from
/// the value's Clorus data (see `clorus_interop::data::read`).
pub(crate) const READ: &str = "<read>";

/// The types any value is passed as, its Clorus data, to a generic
/// parameter (`T: Serialize`), when the crates use serde: tried after
/// every other way.
pub(crate) const AS_DATA: &[&str] = &["clorus_interop::data::Data", "&clorus_interop::data::Data"];

/// What ends a combination's types when the call's value is settled as
/// Clorus data, when the crates use serde: for a function whose caller
/// chooses the type it returns (`from_str::<T>`), the call wrapped in
/// `clorus_interop::data::settled`.
pub(crate) const SETTLED: &str = "<settled>";

/// Whether a combination's `types` settle the call's value as data.
pub(crate) fn settles<S: AsRef<str>>(open: &[usize], types: &[S]) -> bool {
    types.len() > open.len() && types.last().is_some_and(|ty| ty.as_ref() == SETTLED)
}

/// Whether accepted `types` pass a value as data: what their combinations
/// were made with.
pub(crate) fn uses_data(types: &[Vec<String>]) -> bool {
    types.iter().flatten().any(|ty| is_data_way(ty))
}

pub(crate) fn is_data_way(ty: &str) -> bool {
    ty == READ || ty == SETTLED || AS_DATA.contains(&ty)
}

/// `expr`, a call, settled as data when a combination's `types` say so.
pub(crate) fn settled_call<S: AsRef<str>>(open: &[usize], types: &[S], expr: String) -> String {
    if settles(open, types) {
        format!("clorus_interop::data::settled({expr})")
    } else {
        expr
    }
}

/// What follows a closure's number of parameters when it returns the
/// Clorus function's value itself: for a function whose bound leaves the
/// closure's return type open (`impl FnOnce() -> T`).
pub(crate) const RETURNING_VALUE: &str = ":value";

/// What follows it when the closure returns a future of the function's
/// value (`F: Fn(T) -> Fut, Fut: Future<Output = U>`): see
/// `clorus_interop::CallbackFuture`.
pub(crate) const RETURNING_FUTURE: &str = ":future";

/// What follows it when the closure returns that future boxed and pinned,
/// as async handler APIs take one (`Fn(T) -> Pin<Box<dyn Future<Output =
/// U> + Send>>`, futures' `BoxFuture`).
pub(crate) const RETURNING_PINNED: &str = ":pinned";

/// What follows it when the closure is an async one, for `AsyncFn(T) -> U`
/// (whose parameter types `rustc` gives an async closure, not one
/// returning a future), awaiting the same future.
pub(crate) const ASYNC: &str = ":async";

/// How a closure is wrapped for a parameter of the type `rustc` named, a
/// closure trait object in a box or behind a reference: `box` for
/// `Box<dyn Fn(i64) -> i64>`, `arc` and `rc` for `Arc` and `Rc`, `ref` and
/// `mut` for `&dyn Fn` and `&mut dyn FnMut`. None for any other type.
pub(crate) fn closure_wrapper(ty: &str) -> Option<&'static str> {
    const BOXES: [(&str, &str); 6] = [
        ("Box<", "box"),
        ("std::boxed::Box<", "box"),
        ("Arc<", "arc"),
        ("std::sync::Arc<", "arc"),
        ("Rc<", "rc"),
        ("std::rc::Rc<", "rc"),
    ];
    // A reference's lifetime (`&'a dyn Fn`) is no part of the trait.
    let without_lifetime = |rest: &str| -> String {
        match rest.strip_prefix('\'') {
            Some(named) => named.split_once(' ').map(|(_, r)| r.to_string()).unwrap_or_default(),
            None => rest.to_string(),
        }
    };
    let (wrapper, inner) = if let Some(rest) = ty.strip_prefix('&') {
        let rest = without_lifetime(rest);
        match rest.strip_prefix("mut ") {
            Some(rest) => ("mut", rest.to_string()),
            None => ("ref", rest),
        }
    } else {
        let (prefix, wrapper) = BOXES.iter().find(|(prefix, _)| ty.starts_with(prefix))?;
        (*wrapper, ty[prefix.len()..].strip_suffix('>')?.to_string())
    };
    let inner = inner.trim().strip_prefix("dyn ")?.trim_start();
    // A higher-ranked closure (`for<'a> Fn(&'a str)`) is one too.
    let inner = match inner.strip_prefix("for<") {
        Some(rest) => rest.split_once("> ").map(|(_, r)| r)?,
        None => inner,
    };
    ["Fn(", "FnMut(", "FnOnce("].iter().any(|t| inner.starts_with(t)).then_some(wrapper)
}

/// Whether `ty` is a plain function pointer (`fn(i64) -> i64`, `unsafe
/// extern "C" fn()`), which holds no closure.
pub(crate) fn is_fn_pointer(ty: &str) -> bool {
    let mut ty = ty.trim();
    if let Some(rest) = ty.strip_prefix("for<") {
        ty = rest.split_once("> ").map(|(_, r)| r).unwrap_or(rest);
    }
    ty = ty.strip_prefix("unsafe ").unwrap_or(ty);
    if let Some(rest) = ty.strip_prefix("extern ") {
        ty = rest.split_once(' ').map(|(_, r)| r).unwrap_or(rest);
    }
    ty.starts_with("fn(")
}

/// Why a call taking a function pointer cannot be made from Clorus.
pub(crate) fn takes_pointer(call: &clorus::RustCall, argument: usize, ty: &str) -> String {
    format!(
        "{}: argument {argument} is a Rust function pointer (`{ty}`), which cannot hold a Clorus function; \
         call it from Rust code written with rust/defn",
        call.path
    )
}

/// The closure `ty` (`CLOSURE`, an optional wrapper and its shape) names,
/// wrapped as its wrapper says (see `closure_wrapper`).
pub(crate) fn wrapped_closure(function: &str, ty: &str) -> String {
    let shape = &ty[CLOSURE.len()..];
    let Some((wrapper, rest)) = shape.split_once(':').filter(|(w, _)| w.parse::<usize>().is_err()) else {
        return closure(function, ty);
    };
    let inner = closure(function, &format!("{CLOSURE}{rest}"));
    match wrapper {
        "box" => format!("Box::new({inner})"),
        "arc" => format!("std::sync::Arc::new({inner})"),
        "rc" => format!("std::rc::Rc::new({inner})"),
        "mut" => format!("&mut {inner}"),
        _ => format!("&{inner}"),
    }
}

/// The wrappers of the closures in `accepted` types, by argument: what
/// `Passing::wrapped` was when they were accepted.
pub(crate) fn wrapped_among(open: &[usize], accepted: &[Vec<String>]) -> BTreeMap<usize, &'static str> {
    let mut wrapped = BTreeMap::new();
    for types in accepted {
        for (at, ty) in types.iter().enumerate().take(open.len()) {
            let Some(shape) = ty.strip_prefix(CLOSURE) else { continue };
            let Some((wrapper, _)) = shape.split_once(':') else { continue };
            if let Some(known) = ["box", "arc", "rc", "ref", "mut"].iter().find(|w| **w == wrapper) {
                wrapped.insert(open[at], *known);
            }
        }
    }
    wrapped
}

/// A closure calling the Clorus function `function` (an expression giving
/// a `clorus_interop::Function`), as `ty` (`CLOSURE` and the rest) says:
/// its number of parameters, whose types are what the function it is
/// passed to says, and its return type, that function's too, unless it
/// returns the Clorus value.
pub(crate) fn closure(function: &str, ty: &str) -> String {
    let shape = &ty[CLOSURE.len()..];
    if let Some((n, expr)) = shape.split_once(returns::RETURNING_LIKE) {
        return returns::closure(function, n.parse().unwrap_or(0), expr);
    }
    let future = shape.strip_suffix(RETURNING_FUTURE).map(|n| (n, "move |", "", false));
    let pinned = shape.strip_suffix(RETURNING_PINNED).map(|n| (n, "move |", "", true));
    let awaited = shape.strip_suffix(ASYNC).map(|n| (n, "async move |", ".await", false));
    if let Some((n, opening, awaits, pin)) = future.or(pinned).or(awaited) {
        let params: Vec<String> = (1..=n.parse().unwrap_or(0)).map(|i| format!("x{i}")).collect();
        let passed: Vec<String> =
            params.iter().map(|p| format!("clorus_interop::callback_arg(clorus_interop::arg_of!({p}))")).collect();
        let future = format!("clorus_interop::callback_future(function.clone(), vec![{}]){awaits}", passed.join(", "));
        let future = if pin { format!("Box::pin({future})") } else { future };
        return format!("{{ let function: clorus_interop::Function = {function}; {opening}{}| {future} }}", params.join(", "));
    }
    let (n, returns) = match shape.strip_suffix(RETURNING_VALUE) {
        Some(n) => (n, " -> clorus_interop::Owned"),
        None => (shape, ""),
    };
    let params: Vec<String> = (1..=n.parse().unwrap_or(0)).map(|i| format!("x{i}")).collect();
    let passed: String = params.iter().map(|p| format!(", {p}")).collect();
    format!(
        "{{ let function: clorus_interop::Function = {function}; move |{}|{returns} {{ clorus_interop::called!(function{passed}) }} }}",
        params.join(", ")
    )
}

/// The kind a value has when it is passed as a type `rustc` named (see
/// `named_types`): any kind, its conversion saying whether it fits.
pub(crate) const ANY_KIND: &str = "_";

/// The most types `rustc` names that a generic argument is tried as.
pub(crate) const MOST_NAMED: usize = 4;

/// The types `rustc` names as expected in what it `said` of a call (the
/// `(f64, f64)` of a `From<(f64, f64)>` it found implemented), which a
/// generic argument may be passed as beside `PASSED_AS`'s: so a value
/// converts to whatever type the function's implementations take.
pub(crate) fn named_types(said: &str) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for (at, _) in said.match_indices("expected `") {
        let rest = &said[at + "expected `".len()..];
        let Some(end) = rest.find('`') else { continue };
        let ty = &rest[..end];
        let passed_as = PASSED_AS.iter().any(|(_, _, candidates)| candidates.contains(&ty)) || collected(ty).is_some();
        if !uninferred(ty) && !passed_as && !ty.contains('&') && !named.iter().any(|n| n == ty) {
            named.push(ty.to_string());
        }
    }
    named.truncate(MOST_NAMED);
    named
}

/// The types among `accepted` that are not `PASSED_AS`'s or copies: those
/// `rustc` named.
pub(crate) fn named_among(accepted: &[Vec<String>]) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for ty in accepted.iter().flatten() {
        let ty = ty.strip_prefix(BY_COPY_OF).unwrap_or(ty);
        let known = ty == BY_COPY
            || ty == BY_TAKING
            || is_data_way(ty)
            || ty.starts_with(CLOSURE)
            || ty.starts_with(LIKE)
            || traits::is_way(ty)
            || collected(ty).is_some()
            || PASSED_AS.iter().any(|(_, _, candidates)| candidates.contains(&ty));
        if !known && !named.iter().any(|n| n == ty) {
            named.push(ty.to_string());
        }
    }
    named
}

/// Each combination of types the `open` arguments of a call can be passed
/// as, those in `copied` as copies and the rest as `PASSED_AS` says, then
/// as the program's reifies (`reified`, the ways `traits::ways` gives),
/// the types `named` and closures: the kinds of value, and the types they
/// are passed as. With `data` (the crates use serde), a value is also
/// passed as its data, and each combination is tried again with the
/// call's value settled as data (see `SETTLED`).
pub(crate) fn combinations(open: &[usize], passing: &Passing) -> Vec<(Vec<&'static str>, Vec<String>)> {
    // Each combination: the kinds, and the types the open arguments get.
    let mut combinations: Vec<(Vec<&str>, Vec<String>)> = vec![(Vec::new(), Vec::new())];
    for i in open {
        let ways = ways_at(*i, passing);
        let mut next = Vec::new();
        for (kinds, types) in &combinations {
            for (kind, ty) in &ways {
                let (mut k, mut t) = (kinds.clone(), types.clone());
                k.push(*kind);
                t.push(ty.clone());
                next.push((k, t));
            }
        }
        combinations = next;
    }
    if passing.data {
        let settled: Vec<_> = combinations
            .iter()
            .map(|(kinds, types)| (kinds.clone(), types.iter().cloned().chain([SETTLED.to_string()]).collect()))
            .collect();
        combinations.extend(settled);
    }
    combinations
}

/// The ways argument `i` may be passed, in the order they are tried: as
/// `passing` says, each with the kind of value it takes.
pub(crate) fn ways_at(i: usize, passing: &Passing) -> Vec<(&'static str, String)> {
    let Passing { copied, statics, named, reified, data, wrapped, likes, likes_at, returns, known, more_collections } = passing;
    let data = *data;
    let mut ways: Vec<(&'static str, String)> = Vec::new();
    if statics.contains(&i) {
        // A string, interned: its only way.
        ways.push((PASSED_AS[0].0, STATIC_STR.to_string()));
    } else if copied.contains(&i) {
        ways.push((COPIED.0, BY_COPY.to_string()));
        if data {
            ways.push((ANY_KIND, READ.to_string()));
        }
        // A value neither copied nor read, taken: tried last, as it
        // uses the handle up.
        ways.push((COPIED.0, BY_TAKING.to_string()));
    } else {
        for (kind, _, candidates) in PASSED_AS {
            ways.extend(candidates.iter().map(|ty| (*kind, ty.to_string())));
        }
        // A reify of a Rust trait, as the struct implementing it: tried
        // before the ways that take any kind of value, as its arm
        // takes only its reify's values.
        ways.extend(reified.iter().map(|ty| (traits::REIFIED.0, ty.clone())));
        // A collection, as a `Vec` of its items' type.
        ways.extend(COLLECTED_AS.iter().map(|(_, _, ty)| (COLLECTED, ty.to_string())));
        if *more_collections {
            ways.extend(COLLECTED_ALSO.iter().map(|(_, _, ty)| (COLLECTED, ty.to_string())));
        }
        // A type `rustc` named takes a value converting to it, or a
        // copy of a handle's value of it.
        ways.extend(named.iter().map(|ty| (ANY_KIND, ty.clone())));
        ways.extend(named.iter().map(|ty| (COPIED.0, format!("{BY_COPY_OF}{ty}"))));
        // A handle, as a copy of its value of its own type: each type
        // the program's values have.
        ways.extend(likes.iter().map(|expr| (COPIED.0, format!("{LIKE}{expr}"))));
        // What the call the value came from returns, when it is a handle.
        let sourced = likes_at.get(&i).into_iter().flatten().filter(|expr| !likes.contains(expr));
        ways.extend(sourced.map(|expr| (COPIED.0, format!("{LIKE}{expr}"))));
        // A function whose code says what it returns, as a closure
        // returning that.
        ways.extend(returns.get(&i).into_iter().flatten().map(|ty| (CALLABLE.0, ty.clone())));
        // A function, as a closure: of each number of parameters; in its
        // box, or behind its reference, for a parameter taking one so.
        match wrapped.get(&i) {
            Some(wrapper) => {
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}{RETURNING_VALUE}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{wrapper}:{n}{RETURNING_PINNED}"))));
            }
            None => {
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_VALUE}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_FUTURE}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{RETURNING_PINNED}"))));
                ways.extend((0..=MOST_CLOSURE_PARAMETERS).map(|n| (CALLABLE.0, format!("{CLOSURE}{n}{ASYNC}"))));
            }
        }
        if data {
            ways.extend(AS_DATA.iter().map(|ty| (ANY_KIND, ty.to_string())));
        }
    }
    // What a Rust call returned may be any kind of value (one it converts
    // to, or a handle): its ways are all kept.
    match known.get(&i).filter(|kind| !kind.starts_with(clorus::RETURNED_KIND)) {
        Some(kind) => ways.into_iter().filter(|(way_kind, ty)| takes_kind(way_kind, ty, kind)).collect(),
        None => ways,
    }
}

/// Whether a way of passing a value, taking values of `way_kind` as `ty`,
/// takes one the code says is of `kind` (see `clorus::RustCall::known`):
/// a way taking any value does; a collection's, one whose items are of
/// its kind, or any for an empty one.
fn takes_kind(way_kind: &str, ty: &str, kind: &str) -> bool {
    if way_kind == ANY_KIND {
        return true;
    }
    match kind.strip_prefix(clorus::COLLECTED_KIND) {
        Some(items) => way_kind == COLLECTED && (items.is_empty() || collected(ty).is_some_and(|(of, _, _)| *of == items)),
        None => way_kind == kind,
    }
}


/// The codes of errors saying only that `rustc` could not tell a type:
/// of a probe whose other arguments are left for it to infer, they say
/// nothing against the way the one argument is passed.
pub(crate) const UNDECIDED: &[&str] = &["E0282", "E0283", "E0284"];

/// Whether what `rustc` said of a way's probe (see `way_probe_source`)
/// rules the way out: an error other than one saying a type could not be
/// told. Without codes, it cannot tell, and does not.
pub(crate) fn rules_out(said: &Rejected) -> bool {
    said.codes.iter().any(|code| !UNDECIDED.contains(&code.as_str()))
}

/// The probe of argument `i` of `call` passed as `ty` alone, its other
/// arguments left for `rustc` to infer: type-checked, never run. Whether
/// `rustc` accepts the way for that argument whatever the others are
/// (`zip`'s, each its own `IntoIterator`), or with others it infers to
/// suit (`max`'s, one `T`).
pub(crate) fn way_probe_source(name: &str, call: &clorus::RustCall, i: usize, ty: &str) -> String {
    format!(
        "#[allow(dead_code, unused)]\nfn {name}() {{\n    let _ = {target}({args});\n}}\n",
        target = call.target(),
        args = with_hints(call, &[i], typed_arguments(call.arity, &[i], &[ty]), true).join(", ")
    )
}

/// The ways of `call`'s `open` arguments worth a probe of each on its own:
/// none when one argument is open (its probes are the combinations); else
/// each way of each argument not passed as a copy, by its probe's name.
pub(crate) fn way_probes(call: &clorus::RustCall, open: &[usize], passing: &Passing) -> Vec<(String, usize, String)> {
    if open.len() < 2 {
        return Vec::new();
    }
    open.iter()
        .filter(|i| !passing.copied.contains(i))
        .flat_map(|i| {
            ways_at(*i, passing).into_iter().enumerate().map(move |(j, (_, ty))| (format!("{}_way{i}_{j}", call.symbol), *i, ty))
        })
        .collect()
}

/// The indexes, among `combinations(open, passing)`, of those no ruled-out
/// way (argument, type) is part of: the combinations still to probe, in
/// the order they are tried.
pub(crate) fn unruled(open: &[usize], passing: &Passing, ruled_out: &BTreeSet<(usize, String)>) -> BTreeSet<usize> {
    combinations(open, passing)
        .iter()
        .enumerate()
        .filter(|(_, (_, types))| !open.iter().zip(types).any(|(i, ty)| ruled_out.contains(&(*i, ty.clone()))))
        .map(|(at, _)| at)
        .collect()
}

/// The probes of an adapter calling `call` whose `open` arguments' types
/// are generic: each the call with those arguments as one combination of
/// `PASSED_AS` types, by name.
pub(crate) fn probes_for(call: &clorus::RustCall, open: &[usize], passing: &Passing) -> Vec<(String, Vec<&'static str>, Vec<String>)> {
    combinations(open, passing)
        .into_iter()
        .enumerate()
        .map(|(i, (kinds, types))| (format!("{}_probe_{i}", call.symbol), kinds, types))
        .collect()
}

/// An adapter's arguments, from its parameters `a1`..: each converted for
/// the parameter it is passed to, those in `open` as `types` say. `callee`
/// is what a conversion's error names.
pub(crate) fn arguments<S: AsRef<str>>(callee: &str, arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    (1..=arity)
        .map(|i| {
            let arg = format!("&{ARG_NEW}{i}, {i}, {callee:?})");
            match open.iter().position(|o| *o == i).map(|at| types[at].as_ref()) {
                Some(BY_COPY) => format!("clorus_interop::cloned({arg})?"),
                Some(BY_TAKING) => format!("clorus_interop::taken({arg})?"),
                Some(STATIC_STR) => format!("clorus_interop::interned({arg})?"),
                Some(READ) => format!("clorus_interop::data::read({arg})?"),
                Some(ty) if ty.starts_with(BY_COPY_OF) => format!("clorus_interop::cloned::<{}>({arg})?", &ty[BY_COPY_OF.len()..]),
                Some(ty) if ty.starts_with(LIKE) => like_argument(ty, &arg).expect("a like way"),
                Some(ty) if ty.starts_with(CLOSURE) => wrapped_closure(&format!("clorus_interop::arg_at({arg})?"), ty),
                Some(ty) if traits::is_way(ty) => traits::argument(ty, &arg).expect("a reify's way"),
                Some(ty) => format!("clorus_interop::arg_at::<{ty}>({arg})?"),
                None => format!("clorus_interop::arg_at({arg})?"),
            }
        })
        .collect()
}

/// `args` (an adapter's, as `arguments` or `typed_arguments` makes them,
/// `typed` for the latter) with each argument `call` hints a Rust type
/// passed as that type (see `clorus::RustCall::hinted`): `rustc` infers a
/// generic parameter from it, so it is never open.
pub(crate) fn with_hints(call: &clorus::RustCall, open: &[usize], mut args: Vec<String>, typed: bool) -> Vec<String> {
    for (i, ty) in &call.hinted {
        if open.contains(i) || *i == 0 || *i > args.len() {
            continue;
        }
        args[*i - 1] = if typed {
            format!("clorus_interop::never::<{ty}>()")
        } else {
            format!("clorus_interop::hinted!({ty}, &{ARG_NEW}{i}, {i}, {:?}))?", call.path)
        };
    }
    args
}

/// The same arguments for code that is type-checked and never run, which
/// names the type a call returns (see `methods`).
pub(crate) fn typed_arguments<S: AsRef<str>>(arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    (1..=arity)
        .map(|i| match open.iter().position(|o| *o == i).map(|at| types[at].as_ref()) {
            Some(ty) if ty.starts_with(BY_COPY_OF) => format!("clorus_interop::never::<{}>()", &ty[BY_COPY_OF.len()..]),
            Some(ty) if ty.starts_with(LIKE) => format!("clorus_interop::never_like(|| clorus_interop::returned_type!({}))", &ty[LIKE.len()..]),
            Some(ty) if ty.starts_with(CLOSURE) => wrapped_closure("clorus_interop::never()", ty),
            Some(ty) if traits::is_way(ty) => traits::never(ty).expect("a reify's way"),
            Some(ty) if ty != BY_COPY && ty != BY_TAKING && ty != READ => format!("clorus_interop::never::<{ty}>()"),
            _ => "clorus_interop::never()".to_string(),
        })
        .collect()
}

/// Expressions, type-checked and never run, of the types the closures
/// among a call's arguments are lent (`&mut Counter` gives `Counter`) or
/// given (a `StyleRefinement`): the call, each such closure replaced by one
/// recording its parameter's type (see `clorus_interop::record_type!`).
pub(crate) fn lent_exprs<S: AsRef<str>>(target: &str, arity: usize, open: &[usize], types: &[S]) -> Vec<String> {
    let mut exprs = Vec::new();
    for (at, ty) in types.iter().enumerate().take(open.len()) {
        let ty = ty.as_ref();
        let Some(shape) = ty.strip_prefix(CLOSURE) else { continue };
        // Its wrapper, if any, and its number of parameters, of a closure
        // returning what it is given (one returning a future does later).
        let (wrapper, rest) = match shape.split_once(':') {
            Some((w, rest)) if w.parse::<usize>().is_err() => (Some(w), rest),
            _ => (None, shape),
        };
        let rest = rest.split(returns::RETURNING_LIKE).next().unwrap_or(rest);
        let Ok(n) = rest.strip_suffix(RETURNING_VALUE).unwrap_or(rest).parse::<usize>() else { continue };
        for j in 1..=n {
            let params: Vec<String> = (1..=n).map(|i| format!("x{i}")).collect();
            // It diverges, so it returns whatever the closure must: a type
            // the call names, or one it leaves to the closure (egui's
            // `CentralPanel::show`), which then falls back to `()`.
            let recording = format!(
                "move |{}| {{ clorus_interop::record_type!(lent, x{j}); unreachable!() }}",
                params.join(", ")
            );
            let recording = match wrapper {
                Some("box") => format!("Box::new({recording})"),
                Some("arc") => format!("std::sync::Arc::new({recording})"),
                Some("rc") => format!("std::rc::Rc::new({recording})"),
                Some("mut") => format!("&mut {recording}"),
                Some(_) => format!("&{recording}"),
                None => recording,
            };
            let mut args = typed_arguments(arity, open, types);
            args[open[at] - 1] = recording;
            exprs.push(format!(
                "{{ let lent = clorus_interop::lent_slot(); let _ = || {target}({}); clorus_interop::lent_type(lent) }}",
                args.join(", ")
            ));
        }
    }
    exprs
}

#[cfg(test)]
mod narrowing_tests {
    use super::*;

    #[test]
    fn a_closures_parameter_is_recorded_as_lent_or_as_given() {
        // `hover(|style| ...)`: one parameter, a value given, not lent.
        // One expression either way: its type says which.
        let exprs = lent_exprs("div.hover", 1, &[1], &[format!("{CLOSURE}1")]);
        assert_eq!(exprs.len(), 1, "{exprs:?}");
        assert!(exprs[0].contains("div.hover(move |x1| { clorus_interop::record_type!(lent, x1);"), "{}", exprs[0]);
    }

    fn said(codes: &[&str]) -> Rejected {
        Rejected { codes: codes.iter().map(|c| c.to_string()).collect(), ..Rejected::default() }
    }

    #[test]
    fn a_hinted_argument_is_passed_as_its_hint_and_never_open() {
        let mut zip = clorus::RustCall::function("std::iter::zip", 2);
        zip.hinted = vec![(1, "Vec<i64>".to_string())];
        let args = with_hints(&zip, &[2], arguments("std::iter::zip", 2, &[2], &["&str"]), false);
        assert!(args[0].starts_with("clorus_interop::hinted!(Vec<i64>, "), "{}", args[0]);
        assert!(args[1].contains("arg_at::<&str>"), "{}", args[1]);
        let typed = with_hints(&zip, &[], typed_arguments(2, &[], &[] as &[&str]), true);
        assert_eq!(typed, vec!["clorus_interop::never::<Vec<i64>>()", "clorus_interop::never()"]);
        // An argument being probed keeps the way it is probed as.
        assert_eq!(with_hints(&zip, &[1], vec!["x".into(), "y".into()], false), vec!["x", "y"]);
    }

    #[test]
    fn a_collection_is_passed_as_a_vec_of_its_items_kind() {
        let ways = ways_at(1, &Passing::default());
        assert!(ways.contains(&(COLLECTED, "Vec<i64>".to_string())) && ways.contains(&(COLLECTED, "Vec<String>".to_string())));
        assert_eq!(collection_guard("Vec<i64>", 2).unwrap(), "clorus_interop::items_are(a2, clorus_interop::Kind::Long)");
        assert_eq!(collection_described("Vec<String>").unwrap(), "a collection of strings");
        assert_eq!(collection_guard("i64", 1), None);
        // Not mistaken for a type rustc named.
        assert!(named_among(&[vec!["Vec<f64>".to_string()]]).is_empty());
    }

    /// An argument whose kind the code says is passed only in that kind's
    /// ways and those taking any value.
    #[test]
    fn a_known_kind_is_passed_only_in_its_ways() {
        let kinds_at = |kind: &str| -> BTreeSet<(&'static str, String)> {
            let passing = Passing { named: vec!["u8".to_string()], known: BTreeMap::from([(1, kind.to_string())]), ..Passing::default() };
            ways_at(1, &passing).into_iter().collect()
        };
        let long = kinds_at("Long");
        assert!(long.iter().all(|(kind, _)| *kind == "Long" || *kind == ANY_KIND), "{long:?}");
        assert!(long.contains(&("Long", "i64".to_string())) && long.contains(&(ANY_KIND, "u8".to_string())));
        let longs = kinds_at("Collected:Long");
        assert_eq!(longs.iter().filter(|(kind, _)| *kind == COLLECTED).cloned().collect::<Vec<_>>(), vec![(COLLECTED, "Vec<i64>".to_string())]);
        // With more collections, as a `Vec` of each type an integer is
        // passed as, and of bytes, as a byte array is.
        let more = Passing { known: BTreeMap::from([(1, "Collected:Long".to_string())]), more_collections: true, ..Passing::default() };
        let integers: BTreeSet<(&str, String)> =
            ["Vec<i64>", "Vec<u8>", "Vec<u64>", "Vec<i32>", "Vec<u32>", "Vec<usize>"].iter().map(|ty| (COLLECTED, ty.to_string())).collect();
        assert_eq!(ways_at(1, &more).into_iter().filter(|(kind, _)| *kind == COLLECTED).collect::<BTreeSet<_>>(), integers);
        assert!(longs.iter().all(|(kind, _)| *kind == COLLECTED || *kind == ANY_KIND), "{longs:?}");
        let empty = kinds_at("Collected:");
        assert_eq!(empty.iter().filter(|(kind, _)| *kind == COLLECTED).count(), COLLECTED_AS.len());
        // A function, only as a closure: never as each type found (gpui's
        // `open_window` given an `fn`, tried as every handle type).
        let function = {
            let passing = Passing {
                likes: vec!["div()".to_string(), "badge()".to_string()],
                known: BTreeMap::from([(1, clorus::CALLABLE_KIND.to_string())]),
                ..Passing::default()
            };
            ways_at(1, &passing)
        };
        assert!(function.iter().all(|(kind, _)| *kind == CALLABLE.0 || *kind == ANY_KIND), "{function:?}");
        assert!(function.iter().any(|(_, ty)| ty.starts_with(CLOSURE)));
        assert!(!function.iter().any(|(_, ty)| ty.starts_with(LIKE)));
    }

    /// Each collection way is its own arm, guarded by its items' kind; an
    /// arm after one of the same kinds without a guard is never added.
    #[test]
    fn collection_arms_are_told_apart_by_their_guards() {
        let zip = clorus::RustCall::function("std::iter::zip", 2);
        let passing = Passing::default();
        let accepted: BTreeSet<String> = probes_for(&zip, &[1, 2], &passing)
            .into_iter()
            .filter(|(_, _, types)| types.iter().all(|t| t.starts_with("Vec<")))
            .map(|(name, _, _)| name)
            .collect();
        let (source, types) = crate::adapters::dispatching_adapter(&zip, &[1, 2], &passing, &accepted).unwrap();
        assert_eq!(types.len(), COLLECTED_AS.len() * COLLECTED_AS.len(), "{types:?}");
        assert!(source.contains("if clorus_interop::items_are(a1, clorus_interop::Kind::Long) && clorus_interop::items_are(a2, clorus_interop::Kind::String)"), "{source}");
        assert!(source.contains("argument 1 must be a collection of integers, doubles, strings or booleans;"), "{source}");
    }

    #[test]
    fn only_a_definite_error_rules_a_way_out() {
        // `zip(i64, _)`: `i64` is not an iterator.
        assert!(rules_out(&said(&["E0277"])));
        // `zip(Vec<i64>, _)`: only the other argument's type is untold.
        assert!(!rules_out(&said(&["E0283"])));
        assert!(!rules_out(&said(&["E0282", "E0284"])));
        // Nothing said of why: not ruled out.
        assert!(!rules_out(&said(&[])));
    }

    #[test]
    fn a_way_is_probed_with_the_other_arguments_left_to_rustc() {
        let zip = clorus::RustCall::function("std::iter::zip", 2);
        let source = way_probe_source("p", &zip, 1, "Vec<i64>");
        assert!(source.contains("std::iter::zip(clorus_interop::never::<Vec<i64>>(), clorus_interop::never())"), "{source}");
    }

    #[test]
    fn one_open_argument_needs_no_probe_of_its_ways_alone() {
        let identity = clorus::RustCall::function("std::convert::identity", 1);
        assert!(way_probes(&identity, &[1], &Passing::default()).is_empty());
        let zip = clorus::RustCall::function("std::iter::zip", 2);
        let ways = way_probes(&zip, &[1, 2], &Passing::default());
        // Each way of each argument, by itself.
        assert_eq!(ways.len(), 2 * ways_at(1, &Passing::default()).len());
    }

    /// Ruling ways out drops exactly the combinations holding one, and
    /// keeps the others' order and indexes (the names the dispatcher
    /// reads).
    #[test]
    fn combinations_without_a_ruled_out_way_keep_their_places() {
        let passing = Passing::default();
        let all = combinations(&[1, 2], &passing);
        let ruled_out: BTreeSet<(usize, String)> = [(1, "i64".to_string()), (2, "&str".to_string())].into();
        let kept = unruled(&[1, 2], &passing, &ruled_out);
        for (at, (_, types)) in all.iter().enumerate() {
            let has_ruled = types[0] == "i64" || types[1] == "&str";
            assert_eq!(kept.contains(&at), !has_ruled, "{types:?}");
        }
        // Nothing ruled out: every combination.
        assert_eq!(unruled(&[1, 2], &passing, &BTreeSet::new()).len(), all.len());
    }

    #[test]
    fn a_value_a_rust_call_returned_is_also_passed_as_that_calls_type() {
        let addr = "tokio::net::TcpListener::local_addr(clorus_interop::never())".to_string();
        let passing = Passing {
            likes_at: BTreeMap::from([(1, vec![addr.clone()])]),
            known: BTreeMap::from([(1, format!("{}clorus_rs_1", clorus::RETURNED_KIND))]),
            ..Passing::default()
        };
        let like = format!("{LIKE}{addr}");
        let first = ways_at(1, &passing);
        assert!(first.iter().any(|(_, ty)| *ty == like), "argument 1 is passed as what local_addr returns");
        assert!(first.iter().any(|(_, ty)| ty == "&str"), "and still as any value: it may have converted to one");
        assert!(!ways_at(2, &passing).iter().any(|(_, ty)| *ty == like), "argument 2 came from no such call");
        assert_eq!(sourced(&passing.likes_at, &[1]), vec![addr.clone()]);
        assert!(sourced(&passing.likes_at, &[2]).is_empty(), "argument 1 is not probed: what it came from is not what the call is probed with");
    }
}
