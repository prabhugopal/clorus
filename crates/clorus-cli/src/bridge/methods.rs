//! Methods of Rust values: `(.dist p q)` on a handle of a `geo::Point`.
//!
//! A method is called on whatever value it is given, as Clojure's
//! reflection calls a Java method: the runtime finds it by the value's Rust
//! type, the name the program calls it by and how many arguments it is
//! given, in a table each bridge library fills when it is loaded. What the
//! table holds is settled by `rustc`:
//!
//! - **The types.** Each Rust function the program calls returns a type,
//!   which Rust names by an expression that is type-checked and never run
//!   (`geo::Point::new(never(), never())`); each method settled on such a
//!   type returns another. A *witness* has `rustc` say what each type is,
//!   so a type reached twice is one, and a value Clorus converts (a
//!   `String`, an `i64`) is no handle to call methods on.
//! - **The entries.** For each type and each method the program calls, an
//!   entry calls the method, passing the value it is called on as the
//!   first of `&self`, `&mut self`, a copy, or the value itself that
//!   `rustc` accepts. A type without the method (or not taking that many
//!   arguments) gets none, so calling it is the runtime's "no method"
//!   error; a method that is there but cannot be called from Clorus gets
//!   an entry raising why.
//!
//! What is settled is kept (`methods.json`) until the dependencies change.

use super::*;
use serde::{Deserialize, Serialize};

/// How an entry passes the value a method is called on, in the order tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Receiver {
    /// Borrowed: `&self`, or `self` of a `Copy` type.
    Shared,
    /// Borrowed mutably: `&mut self`.
    Exclusive,
    /// A copy, for `self` of a `Clone` type: Clojure's values are never
    /// consumed by what they are passed to.
    Copied,
    /// The value itself, for `self` of a type that cannot be copied (a
    /// builder): the handle holds nothing after.
    Taken,
}

const RECEIVERS: [Receiver; 4] = [Receiver::Shared, Receiver::Exclusive, Receiver::Copied, Receiver::Taken];

/// The ways `call` may be passed the value it is called on: Clojure's
/// functions never take it (`(seq builder)` leaves the builder as it was).
fn receivers(call: &clorus::RustCall) -> &'static [Receiver] {
    match call.method.as_deref() {
        // Except the one moving an iterator into its seq.
        Some(clorus_interop::clojure::MOVE_ITEMS) => &RECEIVERS[3..],
        _ if call.is_clojure_function() => &RECEIVERS[..3],
        _ => &RECEIVERS,
    }
}

/// What a call that cannot be made on a type settles as: an entry raising
/// why, for a method the program calls; none for Clojure's functions, so
/// the type has no such function and Clojure's own error says so.
fn cannot_settle(call: &clorus::RustCall, message: String) -> Settled {
    if call.is_clojure_function() {
        Settled::Absent
    } else {
        Settled::Refused { message }
    }
}

impl Receiver {
    /// The receiver, from the handle's slot `receiver`.
    fn from_slot(self) -> &'static str {
        match self {
            Receiver::Shared => "(&*receiver.read()?)",
            Receiver::Exclusive => "(&mut *receiver.write()?)",
            Receiver::Copied => "(*receiver.read()?).clone()",
            Receiver::Taken => "receiver.take()?",
        }
    }

    /// The receiver, from `of`, a value of its type that is never made.
    fn typed(self, of: &str) -> String {
        match self {
            Receiver::Shared => format!("(&{of})"),
            Receiver::Exclusive => format!("(&mut {of})"),
            Receiver::Copied | Receiver::Taken => of.to_string(),
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Receiver::Shared => "&self",
            Receiver::Exclusive => "&mut self",
            Receiver::Copied => "a copy of self",
            Receiver::Taken => "self",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Receiver::Shared => "shared",
            Receiver::Exclusive => "exclusive",
            Receiver::Copied => "copied",
            Receiver::Taken => "taken",
        }
    }
}

/// A type the program's values can have.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Candidate {
    /// An expression, type-checked and never run, whose value is what a
    /// call returns: its type, once `returned!` has made a Clorus value of
    /// it (an `Ok` unwrapped, a reference copied), is the candidate's.
    expr: String,
    /// What `rustc` calls the type: None until a witness has said.
    name: Option<Named>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Named {
    /// A type Clorus holds as handles, by `rustc`'s name for it.
    Handle(String),
    /// Not one to register methods on: Clorus data, a type another
    /// candidate is, or an expression `rustc` could not type.
    Not,
}

/// What `rustc` settled of one method on one type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Settled {
    /// The type has no such method taking that many arguments.
    Absent,
    /// An entry calls it, passing the value as `receiver` says; arguments
    /// in `open` (generic ones) as each of `types` says.
    Entry { receiver: Receiver, open: Vec<usize>, types: Vec<Vec<String>> },
    /// The type has it, and Clorus cannot call it: why.
    Refused { message: String },
}

/// What `rustc` settled of a program's methods.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Methods {
    /// What the dependencies were when these were settled.
    key: String,
    /// Only ever added to while `key` holds: entries are named by index.
    candidates: Vec<Candidate>,
    /// By method call (its symbol), then candidate.
    settled: BTreeMap<String, BTreeMap<usize, Settled>>,
}

/// How deep a chain of types reached through methods is followed: each
/// round settles the methods of the types the last one found.
const MOST_ROUNDS: usize = 8;

/// Codes of the errors that say a type has no such method, or none taking
/// that many arguments.
const ABSENT: &[&str] = &["E0599", "E0061"];

/// Codes of the errors that say a value borrows another for longer than
/// the call: what a handle cannot hold.
const BORROWING: &[&str] = &["E0597", "E0716", "E0515", "E0521", "E0310", "E0759", "E0505"];

pub(super) fn file(target: &Path) -> PathBuf {
    bridge_dir(target).join("methods.json")
}

/// An expression of the value a call returns, as `returned!` converts it:
/// what methods are called on, never run.
fn returned_of(expr: &str) -> String {
    format!("clorus_interop::type_of(|| clorus_interop::returned_type!({expr}))")
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

impl Methods {
    fn handle_name(&self, candidate: usize) -> Option<&str> {
        match &self.candidates[candidate].name {
            Some(Named::Handle(name)) => Some(name),
            _ => None,
        }
    }

    /// Add the types the program's calls return: each function call's, in
    /// each way it is called, and each settled method's on a type found.
    fn add_candidates(
        &mut self,
        functions: &[(clorus::RustCall, Vec<usize>, Vec<Vec<String>>)],
        methods: &[clorus::RustCall],
        lent: &[String],
    ) {
        let mut exprs = lent.to_vec();
        for (call, open, all_types) in functions {
            for types in all_types {
                let types: Vec<&str> = types.iter().map(String::as_str).collect();
                exprs.push(settled_call(open, &types, format!("{}({})", call.target(), typed_arguments(call.arity, open, &types).join(", "))));
                // And the values its closures are lent.
                exprs.extend(lent_exprs(call, open, &types));
            }
        }
        let giving_data = |call: &clorus::RustCall| {
            call.method.as_deref().is_some_and(|name| clorus_interop::clojure::GIVING_DATA.contains(&name))
        };
        for call in methods.iter().filter(|call| !giving_data(call)) {
            for (candidate, settled) in self.settled.get(&call.symbol).into_iter().flatten() {
                let Settled::Entry { receiver, open, types: all_types } = settled else { continue };
                if self.handle_name(*candidate).is_none() {
                    continue;
                }
                let of = receiver.typed(&returned_of(&self.candidates[*candidate].expr));
                for types in all_types {
                    let types: Vec<&str> = types.iter().map(String::as_str).collect();
                    exprs.push(settled_call(open, &types, format!("{of}.{}({})", call.path, typed_arguments(call.arity, open, &types).join(", "))));
                }
            }
        }
        for expr in exprs {
            if !self.candidates.iter().any(|c| c.expr == expr) {
                self.candidates.push(Candidate { expr, name: None });
            }
        }
    }

    /// Make the entry named `entry` one raising why `rustc` rejected it.
    pub(super) fn refuse(&mut self, entry: &str, calls: &BTreeMap<String, clorus::RustCall>, said: &str) {
        let Some((symbol, candidate)) = entry.rsplit_once("_t") else { return };
        let (Some(call), Ok(candidate)) = (calls.get(symbol), candidate.parse::<usize>()) else { return };
        let type_name = self.handle_name(candidate).unwrap_or("?").to_string();
        let message = format!("{type_name}.{} cannot be called with {} argument{}: {said}", call.path, call.arity, plural(call.arity));
        self.settled.entry(symbol.to_string()).or_default().insert(candidate, cannot_settle(call, message));
    }

    /// The entries to build, by symbol, and the initializer's statements
    /// registering them: for each method the program calls, on each type
    /// that has it.
    pub(super) fn entries(
        &self,
        calls: &BTreeMap<String, clorus::RustCall>,
        contracts: &super::interface::Contracts,
    ) -> (BTreeMap<String, String>, Vec<String>) {
        let mut entries = BTreeMap::new();
        let mut registrations = Vec::new();
        for call in calls.values().filter(|c| c.is_method()) {
            for (candidate, settled) in self.settled.get(&call.symbol).into_iter().flatten() {
                let Some(type_name) = self.handle_name(*candidate) else { continue };
                let expr = &self.candidates[*candidate].expr;
                let name = format!("{}_t{candidate}", call.symbol);
                // A method a contract may not list is checked as it is
                // called (Clojure's functions are no methods it lists).
                let guarded = !contracts.is_empty() && !call.is_clojure_function();
                let source = match settled {
                    Settled::Absent => continue,
                    Settled::Entry { receiver, open, types } => {
                        entry_source(&name, call, type_name, expr, *receiver, open, types, guarded)
                    }
                    Settled::Refused { message } => refused_source(&name, call, type_name, message),
                };
                entries.insert(name.clone(), source);
                registrations.push(format!(
                    "clorus_interop::add_method(|| clorus_interop::returned_type!({expr}), {:?}, {}, {name});",
                    call.method.as_deref().unwrap_or(&call.path),
                    call.arity,
                ));
            }
        }
        (entries, registrations)
    }
}

impl Methods {
    /// The methods the program calls on values of types a crate (`root`)
    /// makes, by type (its name, last segment), as the program names them:
    /// what `clorus interface` lists in the crate's contract.
    pub(super) fn called_on(&self, calls: &BTreeMap<String, clorus::RustCall>, root: &str) -> BTreeMap<String, BTreeSet<String>> {
        let made_by = format!("{root}::");
        let mut by_type: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for call in calls.values().filter(|c| c.is_method() && !c.is_clojure_function()) {
            for (candidate, settled) in self.settled.get(&call.symbol).into_iter().flatten() {
                let Some(type_name) = self.handle_name(*candidate) else { continue };
                if matches!(settled, Settled::Absent) || !self.candidates[*candidate].expr.contains(&made_by) {
                    continue;
                }
                let plain = type_name.split('<').next().unwrap_or(type_name);
                let short = plain.rsplit("::").next().unwrap_or(plain).to_string();
                by_type.entry(short).or_default().insert(call.method.clone().unwrap_or_else(|| call.path.clone()));
            }
        }
        by_type
    }
}

/// What a method call is called in errors: `.dist`, as the program writes it.
fn label(call: &clorus::RustCall) -> String {
    format!(".{}", call.method.as_deref().unwrap_or(&call.path))
}

/// An entry: `call`'s method on the type `expr` names, the value passed as
/// `receiver` says, arguments in `open` passed as each of `types` (none
/// open: one way). `rustc` checks it as a probe, and it is built as is.
fn entry_source(
    name: &str,
    call: &clorus::RustCall,
    type_name: &str,
    expr: &str,
    receiver: Receiver,
    open: &[usize],
    types: &[Vec<String>],
    guarded: bool,
) -> String {
    // A contract the method's type's crate has may not list it.
    let guard = if guarded {
        format!(
            "if let Some(why) = crate::clorus_contract_refuses(clorus_interop::type_name_of(|| clorus_interop::returned_type!({expr})), {method:?}) {{\n            \
             return Err(clorus_interop::Error::new(clorus_interop::ErrorKind::IllegalArgument, why));\n        }}\n        ",
            method = call.path,
        )
    } else {
        String::new()
    };
    // What a conversion's error names: the type's method, as Rust names
    // it, or the Clojure function (`+ on a geo::Point`).
    let label = match call.method.as_deref().and_then(|m| m.strip_prefix("clojure.core/")) {
        Some(function) if call.is_clojure_function() => format!("{function} on a {type_name}"),
        _ => format!("{type_name}.{}", call.path),
    };
    let invoke = |types: &[String]| {
        let args = arguments(&label, call.arity, open, types);
        format!("clorus_interop::returned!({})", settled_call(open, types, format!("{}.{}({})", receiver.from_slot(), call.path, args.join(", "))))
    };
    let body = if open.is_empty() {
        invoke(&[] as &[String])
    } else {
        // Accepted types say which arguments are copies.
        let copied: BTreeSet<usize> =
            open.iter().enumerate().filter(|(at, _)| types.iter().any(|t| t[*at] == BY_COPY || t[*at] == READ)).map(|(_, i)| *i).collect();
        // The reifies passed, as accepted types name them.
        let mut reified: Vec<String> = types.iter().flatten().filter(|t| traits::is_way(t)).cloned().collect();
        reified.dedup();
        let passing = Passing { copied, named: named_among(types), reified, data: uses_data(types), wrapped: wrapped_among(open, types) };
        let arms: Vec<Arm> = combinations(open, &passing)
            .into_iter()
            .filter(|(_, t)| types.iter().any(|accepted| accepted == t))
            .map(|(kinds, t)| Arm { kinds, expression: invoke(&t), types: t })
            .collect();
        dispatching_body(&label, open, &arms)
    };
    let args: String = (1..=call.arity).map(|i| format!("    let a{i} = *args.add({});\n", i - 1)).collect();
    format!(
        "/// `{written}` with {arity} argument{s} on `{type_name}`, passing it as {how}.\n\
         unsafe extern \"C\" fn {name}(receiver: clorus_interop::RawValue, args: *const clorus_interop::RawValue) -> clorus_interop::RawValue {{\n\
         {args}    clorus_interop::call(|| {{\n        \
         {guard}let receiver = clorus_interop::receiver(receiver, || clorus_interop::returned_type!({expr}))?;\n        \
         {body}\n    }})\n}}\n",
        written = self::label(call),
        arity = call.arity,
        s = plural(call.arity),
        how = receiver.describe(),
    )
}

/// An entry raising why a method that is there cannot be called.
fn refused_source(name: &str, call: &clorus::RustCall, type_name: &str, message: &str) -> String {
    format!(
        "/// `{label}` on `{type_name}`, which Clorus cannot call.\n\
         unsafe extern \"C\" fn {name}(receiver: clorus_interop::RawValue, args: *const clorus_interop::RawValue) -> clorus_interop::RawValue {{\n    \
         clorus_interop::call(|| Err(clorus_interop::Error::new(clorus_interop::ErrorKind::IllegalArgument, {message:?})))\n}}\n",
        label = label(call),
    )
}

/// Whether the type `expr` returns has `call` at all, taking its value
/// however the method does (method calls borrow as they need): `rustc`
/// rejects it with `ABSENT`'s errors when not.
fn exists_source(name: &str, call: &clorus::RustCall, expr: &str) -> String {
    let args: Vec<&str> = (0..call.arity).map(|_| "clorus_interop::never()").collect();
    format!(
        "#[allow(unreachable_code, unused)]\nfn {name}() {{\n    \
         let _ = {of}.{method}({args});\n}}\n",
        of = returned_of(expr),
        method = call.path,
        args = args.join(", "),
    )
}

/// A witness: `rustc` rejects it, saying what type `expr` returns.
fn witness_source(name: &str, expr: &str) -> String {
    format!(
        "#[allow(unreachable_code, unused)]\nfn {name}() {{\n    \
         let _: () = clorus_interop::type_of(|| clorus_interop::returned_witness!({expr}));\n}}\n"
    )
}

/// What a witness's error says the type is.
fn named(found: Option<&str>) -> Named {
    let Some(found) = found else { return Named::Not };
    match found.find("Handle<") {
        Some(at) => {
            let inner = &found[at + "Handle<".len()..];
            Named::Handle(inner.strip_suffix('>').unwrap_or(inner).to_string())
        }
        None => Named::Not,
    }
}

/// Why a method that is there cannot be called, from what `rustc` said of
/// each way of calling it.
fn refusal(call: &clorus::RustCall, type_name: &str, said: &[&Rejected]) -> String {
    let all: BTreeSet<&str> = said.iter().flat_map(|r| r.codes.iter().map(String::as_str)).collect();
    if all.iter().any(|code| BORROWING.contains(code)) {
        return format!(
            "{type_name}.{} returns a value that borrows what it is called on or given, which Clorus cannot hold",
            call.path
        );
    }
    // The last way, the value itself, is the most any call can be given:
    // what stops it is what stops the method.
    let reason = said.iter().rev().find(|r| !r.codes.iter().all(|c| ABSENT.contains(&c.as_str()))).unwrap_or(&said[said.len() - 1]);
    format!("{type_name}.{} cannot be called with {} argument{}: {}", call.path, call.arity, plural(call.arity), reason.said)
}

impl BridgeHost {
    /// Settle the program's methods on the types its values can have, by
    /// asking `rustc`, until no call reaches a type not settled yet.
    pub(super) fn settle_methods(&mut self) -> Result<(), String> {
        let methods: Vec<clorus::RustCall> = self.calls.values().filter(|c| c.is_method()).cloned().collect();
        if methods.is_empty() {
            return Ok(());
        }
        let spec = self.function_spec();
        // A new reify is a new way of passing an argument: settled again.
        let key = format!("{} {}", dependencies_key(&spec, &bridge_dir(&self.target), &cargo_toml(&spec, super::Uses::default())?)?, self.reified_ways().join(" "));
        if self.methods.key != key {
            self.methods = Methods { key, ..Methods::default() };
        }
        let functions = self.function_calls();
        // The types reifies' methods are lent.
        let lent = traits::lent_exprs(&self.settled_reifies());
        // The calls each type is known to have, by one probe each, whose
        // ways of passing the value are probed next: most types have few of
        // the calls, so few are.
        let mut present: BTreeSet<(String, usize)> = BTreeSet::new();
        // Said once for each set of types: a set takes two rounds, whether
        // a type has a call and then how it is passed.
        let mut announced = None;
        for _ in 0..MOST_ROUNDS * 2 {
            self.methods.add_candidates(&functions, &methods, &lent);
            let unnamed: Vec<usize> = (0..self.methods.candidates.len()).filter(|k| self.methods.candidates[*k].name.is_none()).collect();
            let unsettled: Vec<(&clorus::RustCall, usize)> = methods
                .iter()
                .flat_map(|call| (0..self.methods.candidates.len()).map(move |k| (call, k)))
                .filter(|(call, k)| {
                    !matches!(self.methods.candidates[*k].name, Some(Named::Not))
                        && !self.methods.settled.get(&call.symbol).is_some_and(|s| s.contains_key(k))
                })
                .collect();
            let (pending, unknown): (Vec<_>, Vec<_>) =
                unsettled.into_iter().partition(|(call, k)| present.contains(&(call.symbol.clone(), *k)));
            if unnamed.is_empty() && unknown.is_empty() && pending.is_empty() {
                break;
            }
            let checking = format!("Rust methods ({} on {} types)", methods.len(), self.methods.candidates.len());
            if announced.as_ref() != Some(&checking) {
                crate::status::status("Checking", &checking);
                announced = Some(checking);
            }
            let mut probes = BTreeMap::new();
            for k in &unnamed {
                probes.insert(format!("clorus_witness_t{k}"), witness_source(&format!("clorus_witness_t{k}"), &self.methods.candidates[*k].expr));
            }
            for (call, k) in &unknown {
                let name = format!("{}_t{k}_exists", call.symbol);
                probes.insert(name.clone(), exists_source(&name, call, &self.methods.candidates[*k].expr));
            }
            for (call, k) in &pending {
                for receiver in receivers(call) {
                    let name = format!("{}_t{k}_{}", call.symbol, receiver.tag());
                    let expr = &self.methods.candidates[*k].expr;
                    probes.insert(name.clone(), entry_source(&name, call, "?", expr, *receiver, &[], &[], false));
                }
            }
            let rejected = check(&spec, &probes, &self.target)?;
            self.name_candidates(&unnamed, &rejected);
            for (call, k) in unknown {
                let absent = rejected
                    .get(&format!("{}_t{k}_exists", call.symbol))
                    .is_some_and(|r| !r.codes.is_empty() && r.codes.iter().all(|c| ABSENT.contains(&c.as_str())));
                if absent {
                    self.methods.settled.entry(call.symbol.clone()).or_default().insert(k, Settled::Absent);
                } else {
                    present.insert((call.symbol.clone(), k));
                }
            }

            let mut to_probe = Vec::new();
            for (call, k) in pending {
                let Some(type_name) = self.methods.handle_name(k).map(str::to_string) else { continue };
                let said: Vec<Option<&Rejected>> =
                    receivers(call).iter().map(|r| rejected.get(&format!("{}_t{k}_{}", call.symbol, r.tag()))).collect();
                let settled = if let Some(at) = said.iter().position(Option::is_none) {
                    Settled::Entry { receiver: receivers(call)[at], open: Vec::new(), types: vec![Vec::new()] }
                } else {
                    let said: Vec<&Rejected> = said.into_iter().flatten().collect();
                    if said.iter().all(|r| r.codes.iter().all(|c| ABSENT.contains(&c.as_str()))) {
                        Settled::Absent
                    } else if said.iter().any(|r| !r.passed().is_empty() && r.open.len() <= 2) {
                        to_probe.push((call.clone(), k, said.iter().map(|r| (*r).clone()).collect::<Vec<_>>()));
                        continue;
                    } else {
                        cannot_settle(call, refusal(call, &type_name, &said))
                    }
                };
                self.methods.settled.entry(call.symbol.clone()).or_default().insert(k, settled);
            }
            if !to_probe.is_empty() {
                self.probe_methods(&spec, &to_probe)?;
            }
        }
        Ok(())
    }

    /// Name `unnamed` candidates by what their witnesses' errors say; a
    /// type an earlier candidate is already is not one again.
    fn name_candidates(&mut self, unnamed: &[usize], rejected: &BTreeMap<String, Rejected>) {
        for k in unnamed {
            let found = rejected.get(&format!("clorus_witness_t{k}")).and_then(|r| r.found.as_deref());
            let mut name = named(found);
            if let Named::Handle(type_name) = &name {
                let earlier = (0..*k).any(|j| self.methods.handle_name(j) == Some(type_name.as_str()));
                if earlier {
                    name = Named::Not;
                }
            }
            self.methods.candidates[*k].name = Some(name);
        }
    }

    /// Settle methods generic in their arguments: for each way of passing
    /// the value that `rustc` could not tell an argument's type for, which
    /// types it accepts; the first way any is accepted for is the entry.
    fn probe_methods(&mut self, spec: &BridgeSpec, methods: &[(clorus::RustCall, usize, Vec<Rejected>)]) -> Result<(), String> {
        let reified = self.reified_ways();
        let data = Uses::in_target(&self.target).serde;
        let mut probes = BTreeMap::new();
        for (call, k, said) in methods {
            let expr = &self.methods.candidates[*k].expr;
            for (receiver, rejected) in receivers(call).iter().zip(said) {
                let open = rejected.passed();
                if open.is_empty() || rejected.open.len() > 2 {
                    continue;
                }
                for (i, (_, types)) in combinations(&open, &rejected.passing(&reified, data)).into_iter().enumerate() {
                    let name = format!("{}_t{k}_{}_c{i}", call.symbol, receiver.tag());
                    let types: Vec<Vec<String>> = vec![types];
                    probes.insert(name.clone(), entry_source(&name, call, "?", expr, *receiver, &open, &types, false));
                }
            }
        }
        let refused = check(spec, &probes, &self.target)?;
        for (call, k, said) in methods {
            let type_name = self.methods.handle_name(*k).unwrap_or("?").to_string();
            let mut settled = None;
            for (receiver, rejected) in receivers(call).iter().zip(said) {
                let open = rejected.passed();
                if open.is_empty() || rejected.open.len() > 2 {
                    continue;
                }
                let types: Vec<Vec<String>> = combinations(&open, &rejected.passing(&reified, data))
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !refused.contains_key(&format!("{}_t{k}_{}_c{i}", call.symbol, receiver.tag())))
                    .map(|(_, (_, types))| types)
                    .collect();
                if !types.is_empty() {
                    settled = Some(Settled::Entry { receiver: *receiver, open, types });
                    break;
                }
            }
            let settled = settled.unwrap_or_else(|| {
                cannot_settle(
                    call,
                    format!(
                        "{type_name}.{} cannot be called with {} argument{}: no kind of value Clorus passes is one it takes",
                        call.path,
                        call.arity,
                        plural(call.arity)
                    ),
                )
            });
            self.methods.settled.entry(call.symbol.clone()).or_default().insert(*k, settled);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clojures_functions_never_take_the_value_but_to_move_an_iterator() {
        let functions = clorus::RustCall::clojure_functions();
        let of = |name: &str| functions.iter().find(|c| c.method.as_deref() == Some(name)).expect(name);
        assert!(!receivers(of(clorus_interop::clojure::ADD)).contains(&Receiver::Taken));
        assert!(!receivers(of(clorus_interop::clojure::ITEMS)).contains(&Receiver::Taken));
        assert_eq!(receivers(of(clorus_interop::clojure::MOVE_ITEMS)), &[Receiver::Taken]);
        let method = clorus::RustCall::method("build", 0);
        assert_eq!(receivers(&method), &RECEIVERS);
        // A Clojure function a type cannot have is none; a method the
        // program calls says why.
        assert_eq!(cannot_settle(of(clorus_interop::clojure::COUNT), "no".into()), Settled::Absent);
        assert_eq!(cannot_settle(&method, "no".into()), Settled::Refused { message: "no".into() });
    }

    #[test]
    fn whether_a_type_has_a_call_is_one_line_letting_rust_borrow_as_it_needs() {
        let call = clorus::RustCall::method("dist", 1);
        let source = exists_source("p", &call, "geo::Point::new(clorus_interop::never())");
        assert!(source.contains("returned_type!(geo::Point::new(clorus_interop::never()))).dist(clorus_interop::never());"), "{source}");
        assert!(!source.contains("receiver"), "{source}");
    }

    #[test]
    fn a_witness_names_a_handle_and_nothing_else() {
        assert_eq!(named(Some("Handle<Point>")), Named::Handle("Point".into()));
        assert_eq!(named(Some("clorus_interop::dispatch::Handle<HashMap<String, i64>>")), Named::Handle("HashMap<String, i64>".into()));
        assert_eq!(named(Some("Converted")), Named::Not);
        assert_eq!(named(None), Named::Not);
    }

    #[test]
    fn an_entry_passes_the_value_as_its_receiver_says() {
        let call = clorus::RustCall::method("scale-by", 1);
        let source = entry_source("e", &call, "Point", "geo::origin()", Receiver::Exclusive, &[], &[], false);
        assert!(source.contains("(&mut *receiver.write()?).scale_by("), "{source}");
        assert!(source.contains("let a1 = *args.add(0);"), "{source}");
        assert!(source.contains("clorus_interop::Arg::new(a1, 1, \"Point.scale_by\")"), "{source}");
        assert!(!source.contains("clorus_contract_refuses"), "{source}");
        // With contracts, the method is checked against them as it is called.
        let guarded = entry_source("e", &call, "Point", "geo::origin()", Receiver::Exclusive, &[], &[], true);
        assert!(
            guarded.contains("crate::clorus_contract_refuses(clorus_interop::type_name_of(|| clorus_interop::returned_type!(geo::origin())), \"scale_by\")"),
            "{guarded}"
        );
    }
}
