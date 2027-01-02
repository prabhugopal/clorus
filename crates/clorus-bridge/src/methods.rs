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
/// A method no way of calling settles: absent, for a function of Clojure's
/// the type does not have; else refused, saying why, and what to hint when
/// a function given to it does not say what it returns (`untold_hint`).
fn cannot_settle(call: &clorus::RustCall, message: String, calls: &BTreeMap<String, clorus::RustCall>) -> Settled {
    if call.is_clojure_function() {
        Settled::Absent
    } else {
        Settled::Refused { message: format!("{message}{}", untold_hint(call, calls)), tried: None }
    }
}

/// What `call`'s method is called on, given a reference to the value:
/// through `clorus_interop::receiver!`, so a stream value keeps its
/// stream's methods; one of Clojure's functions (`seq`'s step, `count`)
/// is the value's own, on the value itself.
fn through(call: &clorus::RustCall, reference: String) -> String {
    if call.is_clojure_function() { reference } else { format!("clorus_interop::receiver!({reference})") }
}

impl Receiver {
    /// The receiver, from the handle's slot `receiver`, for `call`'s method
    /// `label` (what a value it takes names as having taken it).
    fn on_slot(self, call: &clorus::RustCall, label: &str) -> String {
        match self {
            Receiver::Shared => through(call, "(&*receiver.read()?)".to_string()),
            Receiver::Exclusive => through(call, "(&mut *receiver.write()?)".to_string()),
            Receiver::Copied => "(*receiver.read()?).clone()".to_string(),
            Receiver::Taken => format!("receiver.take(clorus_interop::Taker::Receiver {{ method: {label:?} }})?"),
        }
    }

    /// The receiver of `call`'s method, from `of`, a value of its type that
    /// is never made.
    fn typed(self, call: &clorus::RustCall, of: &str) -> String {
        match self {
            Receiver::Shared => through(call, format!("(&{of})")),
            Receiver::Exclusive => through(call, format!("(&mut {of})")),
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
    /// The call whose value it is, when it is one's (rather than a value
    /// Rust lends a closure, or an item of a tuple): told it returns a
    /// tuple, if its type is one (see `clorus::RustCall::tuple`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    of: Option<String>,
    /// Whether it is a value a call uses during the call, or an item of
    /// one's tuple.
    #[serde(default, skip_serializing_if = "InCall::is_no")]
    in_call: InCall,
    /// The candidate and the method (its symbol) whose value it is, when it
    /// is a method's: how many times a chain of the program's values
    /// applies a method to make it (see `clorus::RustCall::sites`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<(usize, String)>,
    /// Whether `rustc` named its type with lifetimes (`Scope<'_>`), before
    /// it was found to be another candidate's type or no handle's: a
    /// method's value that borrows from what the method was called on.
    #[serde(default, skip_serializing_if = "is_false")]
    borrows: bool,
    /// For what a lent value derefs to: whether `rustc` named it with no
    /// lifetimes, so the lent value may be passed where it is taken.
    #[serde(default, skip_serializing_if = "is_false")]
    passes: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A candidate from a call that uses its value during the call (see
/// `clorus_interop::returned_in_call!`), whose value borrows: only what
/// borrows nothing in it is a type of the program's values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
enum InCall {
    /// From no such call.
    #[default]
    No,
    /// The value itself: never one, though its tuple's items may be
    /// (`parse_and_optimize`'s `Ok`, names that borrow and rules that do
    /// not).
    Value,
    /// An item of its tuple: one when its type has no lifetimes.
    Item,
    /// What a value Rust lends Clorus code derefs to (gpui's `Context<'_,
    /// V>`'s `App`): never a type of the program's values, but, with no
    /// lifetimes, what the lent value may be passed as (see
    /// `clorus_interop::lent_deref`).
    Deref,
}

impl InCall {
    fn is_no(&self) -> bool {
        *self == InCall::No
    }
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
    /// in `open` (generic ones) as each of `types` says; its value returned
    /// as `returning` says.
    Entry {
        receiver: Receiver,
        open: Vec<usize>,
        types: Vec<Vec<String>>,
        #[serde(default)]
        returning: Returning,
        /// The handle types its arguments' source calls returned when it
        /// was probed (see `ways::sourced`): when they change, it is probed
        /// again.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sourced: Vec<String>,
        /// How many of the types found (`likes`) its generic arguments
        /// were tried as: a type found later is tried too (None: not
        /// counted, an entry kept from before they were).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tried: Option<usize>,
    },
    /// The type has it, and Clorus cannot call it: why. When no way of
    /// passing its arguments was taken, how many of the types found they
    /// were tried as: a type found later may be taken.
    Refused {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tried: Option<usize>,
    },
}

impl Settled {
    /// Whether it was settled before the type that `likes` types found now
    /// includes were: a generic argument may take one of the newer ones.
    fn missed(&self, likes: usize) -> bool {
        match self {
            Settled::Entry { open, tried, .. } => !open.is_empty() && tried.is_none_or(|t| t < likes),
            Settled::Refused { tried, .. } => tried.is_some_and(|t| t < likes),
            Settled::Absent => false,
        }
    }

    /// Whether a generic argument of it may take a reify of a way found
    /// since it was settled: as `missed`, whatever types were found.
    fn may_take_reifies(&self) -> bool {
        match self {
            Settled::Entry { open, .. } => !open.is_empty(),
            Settled::Refused { tried, .. } => tried.is_some(),
            Settled::Absent => false,
        }
    }

    /// What probing it again tries (see `missed`): only the types found
    /// since, and the ways of passing a reify in `newer`; the ways it took
    /// already, kept.
    fn again(&self, newer: &[String]) -> Again {
        let newer = newer.to_vec();
        match self {
            Settled::Entry { tried, types, receiver, .. } => {
                Again { since: tried.unwrap_or(0), receiver: Some(*receiver), kept: types.clone(), newer }
            }
            Settled::Refused { tried, .. } => Again { since: tried.unwrap_or(0), receiver: None, kept: Vec::new(), newer },
            Settled::Absent => Again::default(),
        }
    }
}

/// A method probed again once more types are found (see
/// `Settled::missed`): how many it was tried with, and the ways of passing
/// its arguments it took then, passing the value it is called on as
/// `receiver` says, kept without being checked again. A way passing none
/// of the types found since was refused then, and is not tried again.
#[derive(Debug, Default, Clone, PartialEq)]
struct Again {
    since: usize,
    receiver: Option<Receiver>,
    kept: Vec<Vec<String>>,
    /// The ways of passing a reify found since (see `Methods::newer`).
    newer: Vec<String>,
}

/// How a way of passing a method's arguments is had when probing it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// Checked by `rustc`.
    Checked,
    /// Taken before, kept.
    Kept,
    /// Refused before, passing no type found since.
    Refused,
}

impl Again {
    /// How the way `types` of passing the arguments, the value called on
    /// passed as `receiver` says, is had, `likes` the types found: checked
    /// when it passes one found since.
    fn way(&self, receiver: Receiver, types: &[String], likes: &[String]) -> Way {
        let newer = likes.get(self.since..).unwrap_or(&[]);
        if self.receiver == Some(receiver) && self.kept.iter().any(|kept| kept == types) {
            Way::Kept
        } else if types.iter().any(|ty| ty.strip_prefix(LIKE).is_some_and(|expr| newer.iter().any(|n| n == expr)) || self.newer.contains(ty)) {
            Way::Checked
        } else {
            Way::Refused
        }
    }
}

/// An expression of a type the program may use, found by `add_candidates`:
/// with the symbol of the call whose value it is, and the candidate and
/// method call it comes from (see `Candidate::from`).
type Found = (String, Option<String>, Option<(usize, String)>);

/// What `rustc` settled of a program's methods.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Methods {
    /// What the dependencies were when these were settled.
    key: String,
    /// The ways of passing a reify they were settled with (see
    /// `traits::ways`): one found later is tried as a type found later is.
    #[serde(default)]
    reified: Vec<String>,
    /// The ways of passing a reify found since the methods were settled,
    /// that a method taking a generic argument is probed again with: only
    /// while settling.
    #[serde(skip)]
    newer: Vec<String>,
    /// Only ever added to while `key` holds: entries are named by index.
    candidates: Vec<Candidate>,
    /// By method call (its symbol), then candidate.
    settled: BTreeMap<String, BTreeMap<usize, Settled>>,
    /// The traits a method comes from that its call needs in scope (`rustc`
    /// said to import them), by method call and candidate: `bg` of gpui's
    /// `Styled` on a `Div`.
    #[serde(default)]
    traits: BTreeMap<String, BTreeMap<usize, Vec<String>>>,
    /// The methods being probed again, by method call and candidate (see
    /// `Again`): only while settling.
    #[serde(skip)]
    again: BTreeMap<(String, usize), Again>,
}

/// How deep a chain of types reached through methods is followed: each
/// round settles the methods of the types the last one found.
const MOST_ROUNDS: usize = 8;

/// Codes of the errors that say a type has no such method, or none taking
/// that many arguments; or no such field a program can read: none
/// (`E0609`, `E0610` of a number), a private one (`E0616`), or a method of
/// the name (`E0615`).
const ABSENT: &[&str] = &["E0599", "E0061", "E0609", "E0610", "E0615", "E0616"];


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

/// A way a method is settled on a type, as code type-checked and never run:
/// `target` the method on a value of the type (`(&mut app).new`), called
/// with its open arguments passed as `types`, `uses` the traits it needs in
/// scope.
struct SettledWay {
    /// The candidate it is a method of.
    receiver: usize,
    target: String,
    field: bool,
    uses: String,
    arity: usize,
    open: Vec<usize>,
    types: Vec<String>,
}

impl SettledWay {
    /// The call's value.
    fn value(&self) -> String {
        let args = typed_arguments(self.arity, &self.open, &self.types).join(", ");
        settled_call(&self.open, &self.types, if self.field { format!("(&{})", self.target) } else { format!("{}({args})", self.target) })
    }

    /// `expr` with the traits in scope.
    fn scoped(&self, expr: String) -> String {
        if self.uses.is_empty() { expr } else { format!("{{ {}{expr} }}", self.uses) }
    }
}

impl Methods {
    /// Each way `call` is settled on a type a handle names.
    fn settled_ways(&self, call: &clorus::RustCall) -> Vec<SettledWay> {
        self.ways_returning(call, Returning::Kept)
    }

    /// Each way `call` is settled on a type a handle names, its value
    /// returned as `returning` says.
    fn ways_returning(&self, call: &clorus::RustCall, returning: Returning) -> Vec<SettledWay> {
        let mut ways = Vec::new();
        for (candidate, settled) in self.settled.get(&call.symbol).into_iter().flatten() {
            let Settled::Entry { receiver, open, types: all_types, returning: settled_returning, .. } = settled else { continue };
            if *settled_returning != returning {
                continue;
            }
            if self.handle_name(*candidate).is_none() {
                continue;
            }
            let of = receiver.typed(call, &returned_of(&self.candidates[*candidate].expr));
            // A method of a trait is typed with the trait in scope.
            let uses: String = self.traits_of(&call.symbol, *candidate).iter().map(|t| format!("#[allow(unused_imports)] use {t} as _; ")).collect();
            for types in all_types {
                ways.push(SettledWay { receiver: *candidate, target: format!("{of}.{}", call.method_path()), field: call.is_field(), uses: uses.clone(), arity: call.arity, open: open.clone(), types: types.clone() });
            }
        }
        ways
    }

    /// Expressions of the values `call` returns, one per way it is settled
    /// (never run): what a closure returning its value returns.
    pub(super) fn value_exprs(&self, call: &clorus::RustCall) -> Vec<String> {
        self.settled_ways(call).iter().map(|way| way.scoped(way.value())).collect()
    }

    /// The traits `call`'s method on candidate `k` needs in scope.
    fn traits_of(&self, call: &str, k: usize) -> &[String] {
        self.traits.get(call).and_then(|t| t.get(&k)).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Whether the value method `symbol` returns on candidate `receiver`
    /// borrows from it, or is not known not to: the value of a method on a
    /// type with lifetimes whose value has them too (see `Candidate`). A
    /// value used during the call (its items walked) is not kept.
    fn value_borrows(&self, receiver: usize, symbol: &str) -> bool {
        self.candidates
            .iter()
            .filter(|c| !matches!(c.in_call, InCall::Value | InCall::Deref) && c.from.as_ref().is_some_and(|(k, s)| *k == receiver && s == symbol))
            .any(|c| c.borrows || c.name.is_none())
    }

    fn handle_name(&self, candidate: usize) -> Option<&str> {
        match &self.candidates[candidate].name {
            Some(Named::Handle(name)) => Some(name),
            _ => None,
        }
    }

    /// How many times the chain of methods that made candidate `k` applies
    /// the method `symbol`.
    fn applications(&self, symbol: &str, mut k: usize) -> usize {
        let mut times = 0;
        // Each step is to an earlier candidate: the walk ends.
        while let Some((from, method)) = self.candidates[k].from.as_ref().filter(|(from, _)| *from < k) {
            if method == symbol {
                times += 1;
            }
            k = *from;
        }
        times
    }

    /// Whether the program's values can have the value of `call` applied to
    /// candidate `receiver`: a chain applies a method at most as many times
    /// as the program calls it (see `clorus::RustCall::sites`).
    fn reaches(&self, call: &clorus::RustCall, receiver: usize) -> bool {
        call.sites == 0 || self.applications(&call.symbol, receiver) < call.sites
    }

    /// Add the types the program's calls return: each function call's, in
    /// each way it is called, and each settled method's on a type found.
    fn add_candidates(
        &mut self,
        functions: &[crate::host::FunctionCall],
        methods: &[clorus::RustCall],
        lent: &[String],
    ) {
        // Each with the call whose value it is, and the candidate it is a
        // method of.
        let mut exprs: Vec<Found> = lent.iter().map(|expr| (expr.clone(), None, None)).collect();
        let mut in_call: Vec<Candidate> = Vec::new();
        for (call, open, all_types) in functions {
            for types in all_types {
                let types: Vec<&str> = types.iter().map(String::as_str).collect();
                let expr = settled_call(open, &types, format!("{}({})", call.target(), with_hints(call, open, typed_arguments(call.arity, open, &types), true).join(", ")));
                if call.in_call {
                    in_call.extend(in_call_exprs(&expr));
                } else {
                    exprs.push((expr, Some(call.symbol.clone()), None));
                }
                // And the values its closures are lent.
                exprs.extend(lent_exprs(&call.target(), call.arity, open, &types).into_iter().map(|expr| (expr, None, None)));
            }
        }
        let giving_data = |call: &clorus::RustCall| {
            call.method.as_deref().is_some_and(|name| clorus_interop::clojure::GIVING_DATA.contains(&name))
        };
        // A chain's value is used in its call (see `clorus::RustCall::chained`).
        for call in methods.iter().filter(|call| !giving_data(call) && !call.is_chain()) {
            for way in self.settled_ways(call).into_iter().filter(|way| self.reaches(call, way.receiver)) {
                let from = Some((way.receiver, call.symbol.clone()));
                exprs.push((way.scoped(way.value()), Some(call.symbol.clone()), from.clone()));
                // And the values its closures are lent (`run`'s `&mut App`).
                exprs.extend(lent_exprs(&way.target, call.arity, &way.open, &way.types).into_iter().map(|e| (way.scoped(e), None, from.clone())));
            }
            for way in self.ways_returning(call, Returning::InCall).into_iter().filter(|way| self.reaches(call, way.receiver)) {
                in_call.extend(
                    in_call_exprs(&way.value()).into_iter().map(|c| Candidate { expr: way.scoped(c.expr), from: Some((way.receiver, call.symbol.clone())), ..c }),
                );
            }
        }
        // What each value Rust lends Clorus code derefs to: a closure's, a
        // reify's method's (gpui's `render`'s `Context<'_, V>`).
        let derefs: Vec<Candidate> = exprs.iter().filter(|(expr, ..)| expr.contains(LENT)).map(|(expr, ..)| deref_candidate(expr)).collect();
        let whole = exprs.into_iter().map(|(expr, of, from)| Candidate { expr, name: None, of, in_call: InCall::No, from, borrows: false, passes: false });
        for candidate in whole.chain(in_call).chain(derefs) {
            if !self.candidates.iter().any(|c| c.expr == candidate.expr) {
                self.candidates.push(candidate);
            }
        }
    }

    /// Make the entry named `entry` one raising why `rustc` rejected it.
    pub(super) fn refuse(&mut self, entry: &str, calls: &BTreeMap<String, clorus::RustCall>, said: &str) {
        let Some((symbol, candidate)) = entry.rsplit_once("_t") else { return };
        let (Some(call), Ok(candidate)) = (calls.get(symbol), candidate.parse::<usize>()) else { return };
        let type_name = self.handle_name(candidate).unwrap_or("?").to_string();
        let message = format!("{type_name}.{} cannot be called with {} argument{}: {said}", call.path, call.arity, plural(call.arity));
        self.settled.entry(symbol.to_string()).or_default().insert(candidate, cannot_settle(call, message, calls));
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
                    // A type with lifetimes (`Context<'_, V>`) is one Rust
                    // lends for a call, reached only while the call runs; a
                    // method whose value keeps its lifetimes (`Scope<'_>`)
                    // would outlive the call.
                    Settled::Entry { .. } if has_lifetimes(type_name) && self.value_borrows(*candidate, &call.symbol) => refused_source(
                        &name,
                        call,
                        type_name,
                        &format!(
                            "{type_name}.{}: its value borrows from the {type_name} Rust lends Clorus code for a call, so it cannot be kept past that call",
                            call.path
                        ),
                    ),
                    Settled::Entry { receiver, open, types, returning, .. } => entry_source(
                        &name,
                        call,
                        type_name,
                        expr,
                        *receiver,
                        (open, types),
                        *returning,
                        guarded,
                        self.traits_of(&call.symbol, *candidate),
                    ),
                    Settled::Refused { message, .. } => refused_source(&name, call, type_name, message),
                };
                entries.insert(name.clone(), source);
                registrations.push(format!(
                    "clorus_interop::add_method(|| clorus_interop::returned_type!({expr}), {:?}, {}, {name});",
                    call.method.as_deref().unwrap_or(&call.path),
                    call.arity,
                ));
            }
        }
        // A value Rust lends a closure, of a type with no lifetimes, may be
        // passed on to Rust as `&T` or `&mut T` (gpui's `&mut App`).
        let mut passable = BTreeSet::new();
        for (k, candidate) in self.candidates.iter().enumerate() {
            let Some(type_name) = self.handle_name(k) else { continue };
            if candidate.expr.contains(LENT) && !has_lifetimes(type_name) && passable.insert(type_name.to_string()) {
                registrations.push(format!("clorus_interop::lent_passable(|| clorus_interop::returned_type!({}));", candidate.expr));
            }
        }
        // And one that derefs to a type with no lifetimes, where that is
        // taken (gpui's `Context<'_, V>` as `&mut App`).
        for candidate in self.candidates.iter().filter(|c| c.in_call == InCall::Deref && c.passes) {
            if let Some(lent) = lent_of_deref(&candidate.expr) {
                registrations.push(format!("clorus_interop::lent_deref(|| clorus_interop::returned_type!({lent}));"));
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
                by_type.entry(short).or_default().insert(call.method_name().unwrap_or(&call.path).to_string());
            }
        }
        by_type
    }
}

/// What a method call is called in errors: `.dist`, as the program writes it.
fn label(call: &clorus::RustCall) -> String {
    format!(".{}", call.method_name().unwrap_or(&call.path))
}

/// An entry: `call`'s method on the type `expr` names, the value passed as
/// `receiver` says, arguments in `open` passed as each of `types` (none
/// open: one way), its value returned as `returning` says. `rustc` checks
/// it as a probe, and it is built as is.
#[allow(clippy::too_many_arguments)]
fn entry_source(
    name: &str,
    call: &clorus::RustCall,
    type_name: &str,
    expr: &str,
    receiver: Receiver,
    (open, types): (&[usize], &[Vec<String>]),
    returning: Returning,
    guarded: bool,
    traits: &[String],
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
        let args = with_hints(call, open, arguments(&label, call.arity, open, types), false);
        let applied = call.applied_on(&receiver.on_slot(call, &label), &args, true);
        // A chain is a `Result` of the two calls (see `clorus_interop::chained!`).
        let applied = if call.is_chain() { format!("{applied}?") } else { applied };
        returning.returned(&settled_call(open, types, applied), call.tuple)
    };
    let body = if open.is_empty() {
        invoke(&[] as &[String])
    } else {
        // Accepted types say which arguments are copies.
        let copied: BTreeSet<usize> =
            open.iter().enumerate().filter(|(at, _)| types.iter().any(|t| t[*at] == BY_COPY || t[*at] == BY_TAKING || t[*at] == READ)).map(|(_, i)| *i).collect();
        // The reifies passed, as accepted types name them.
        let mut reified: Vec<String> = types.iter().flatten().filter(|t| traits::is_way(t)).cloned().collect();
        reified.dedup();
        // And which are strings passed interned.
        let statics: BTreeSet<usize> = open.iter().enumerate().filter(|(at, _)| types.iter().any(|t| t[*at] == STATIC_STR)).map(|(_, i)| *i).collect();
        let passing = Passing {
            copied,
            statics,
            named: named_among(types),
            reified,
            data: uses_data(types),
            wrapped: wrapped_among(open, types),
            likes: likes_among(types),
            likes_at: BTreeMap::new(),
            returns: returns::among(open, types),
            // Accepted types are the known kinds' already.
            known: BTreeMap::new(),
            more_collections: types.iter().flatten().any(|ty| ways::collected_also(ty)),
        };
        let arms: Vec<Arm> = combinations(open, &passing)
            .into_iter()
            .filter(|(_, t)| types.iter().any(|accepted| accepted == t))
            .map(|(kinds, t)| Arm::new(kinds, t.clone(), invoke(&t), open))
            .collect();
        dispatching_body(&label, open, &arms)
    };
    let args: String = (1..=call.arity).map(|i| format!("    let a{i} = *args.add({});\n", i - 1)).collect();
    format!(
        "/// `{written}` with {arity} argument{s} on `{type_name}`, passing it as {how}.\n\
         unsafe extern \"C\" fn {name}(receiver: clorus_interop::RawValue, args: *const clorus_interop::RawValue) -> clorus_interop::RawValue {{\n\
         {args}    clorus_interop::call(|| {{\n        \
         {in_scope}{guard}let receiver = clorus_interop::lent_receiver(receiver, || clorus_interop::returned_type!({expr}))?;\n        \
         {body}\n    }})\n}}\n",
        written = self::label(call),
        arity = call.arity,
        s = plural(call.arity),
        how = receiver.describe(),
        in_scope = in_scope(traits),
    )
}

/// The values a call used during the call gives (see
/// `clorus_interop::returned_in_call!`), as candidates, so they keep their
/// methods as any value does: the output of a future (`accept`'s stream and
/// address), which borrows nothing; the items of the value's tuple
/// (`parse_and_optimize`'s rules, in its `Ok`), the value itself borrowing;
/// and the items it is walked as (`find_iter`'s `Match`), each a type when
/// it borrows nothing. Tied to no call: such a call's tuple is always a
/// vector. Each that a value is not (an iterator's output) names no type.
fn in_call_exprs(value: &str) -> [Candidate; 3] {
    [
        Candidate { expr: format!("clorus_interop::output_of({value})"), name: None, of: None, in_call: InCall::No, from: None, borrows: false, passes: false },
        Candidate { expr: value.to_string(), name: None, of: None, in_call: InCall::Value, from: None, borrows: false, passes: false },
        Candidate {
            expr: format!("clorus_interop::item_of(clorus_interop::returned_type!({value}))"),
            name: None,
            of: None,
            in_call: InCall::Item,
            from: None,
            borrows: false,
            passes: false,
        },
    ]
}

/// The name of the probe of argument `i` of method `symbol`, on candidate
/// `k` passed as `receiver` says, as its `j`th way alone.
fn way_alone(symbol: &str, k: usize, receiver: Receiver, i: usize, j: usize) -> String {
    format!("{symbol}_t{k}_{}_way{i}_{j}", receiver.tag())
}

/// The imports a method of `traits` needs, at the start of a function
/// body: each trait in scope under no name, as nothing else uses it.
fn in_scope(traits: &[String]) -> String {
    traits.iter().map(|t| format!("#[allow(unused_imports)]\n        use {t} as _;\n        ")).collect()
}

/// Whether `rustc` names a type with lifetimes (`Context<'_, V>`): a value
/// that borrows. `'static` borrows nothing (`impl Stream<Item = Greeter> +
/// Send + 'static`), so is none.
/// In the expression of a value Rust lends Clorus code, and of no other.
const LENT: &str = "clorus_interop::lent_slot()";

const DEREF_OF: &str = "clorus_interop::deref_of(clorus_interop::returned_type!(";

/// The candidate for what the value of `lent`, an expression of a value
/// Rust lends Clorus code, derefs to.
fn deref_candidate(lent: &str) -> Candidate {
    Candidate { expr: format!("{DEREF_OF}{lent}))"), name: None, of: None, in_call: InCall::Deref, from: None, borrows: false, passes: false }
}

/// The lent value's expression of a [`deref_candidate`]'s.
fn lent_of_deref(expr: &str) -> Option<&str> {
    expr.strip_prefix(DEREF_OF)?.strip_suffix("))")
}

fn has_lifetimes(type_name: &str) -> bool {
    type_name.split('\'').skip(1).any(|after| {
        let lifetime: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        lifetime != "static"
    })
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
fn exists_source(name: &str, call: &clorus::RustCall, expr: &str, traits: &[String]) -> String {
    let args: Vec<&str> = (0..call.arity).map(|_| "clorus_interop::never()").collect();
    // A method is called through `receiver!`, so a stream value has its
    // stream's methods too. Only "no such method" (`ABSENT`) says a method
    // is absent: one taking `self`, which a reference cannot give, is
    // there, and is probed as its ways of taking the value are. One of
    // Clojure's functions is the value's own, called on it.
    let of = if call.is_clojure_function() { returned_of(expr) } else { through(call, format!("&mut {}", returned_of(expr))) };
    let args: Vec<String> = args.into_iter().map(str::to_string).collect();
    probe_fn(name, call, &format!("{}let _ = {};", in_scope(traits), call.applied_on(&of, &args, false)))
}

/// A probe, `body` the statements of a function named `name`: one
/// returning a `Result` for a chain, whose calls raise (see
/// `clorus_interop::chained!`).
fn probe_fn(name: &str, call: &clorus::RustCall, body: &str) -> String {
    if call.is_chain() {
        format!("#[allow(unreachable_code, unused)]\nfn {name}() -> Result<(), clorus_interop::Error> {{\n    {body}\n    Ok(())\n}}\n")
    } else {
        format!("#[allow(unreachable_code, unused)]\nfn {name}() {{\n    {body}\n}}\n")
    }
}

/// A witness: `rustc` rejects it, saying what type `expr` returns.
fn witness_source(name: &str, expr: &str) -> String {
    format!(
        "#[allow(unreachable_code, unused)]\nfn {name}() {{\n    \
         let _: () = clorus_interop::type_of(|| clorus_interop::returned_witness!({expr}));\n}}\n"
    )
}

/// The same expression without the witness's error, for one `rustc` may
/// not be able to type whole: one passing a `never()` whose type only a
/// bound constrains (a closure lent `&mut App` returning `Entity<V>`, `V:
/// Render`). `rustc` leaves such an ambiguity unsaid in a function that
/// has another error, as every witness has, so it is said here, where it
/// is the only one: a candidate this rejects names no type, as the
/// registration it would make does not build.
fn whole_source(name: &str, expr: &str) -> Option<String> {
    expr.contains("clorus_interop::never()").then(|| {
        format!(
            "#[allow(unreachable_code, unused)]\nfn {name}() {{\n    \
             let _ = clorus_interop::type_of(|| clorus_interop::returned_witness!({expr}));\n}}\n"
        )
    })
}

/// How many items a tuple type `rustc` names has (`(Sender<i64>,
/// Receiver<i64>)`): None for a type that is no tuple, or one longer than
/// `returned!` makes a vector of (six).
fn tuple_items(type_name: &str) -> Option<usize> {
    let inner = type_name.strip_prefix('(')?.strip_suffix(')')?;
    // Commas outside any brackets part the items: `(HashMap<K, V>, u8)` has
    // two.
    let mut depth = 0i32;
    let mut items = 1;
    for c in inner.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => items += 1,
            _ => {}
        }
    }
    // `(A,)` is one item.
    if inner.trim_end().ends_with(',') {
        items -= 1;
    }
    (depth == 0 && !inner.trim().is_empty() && items <= 6).then_some(items)
}

/// What a witness's error says the type is: none while `rustc` has some
/// of it to infer (`Context<'_, _>`), which names no one type.
fn named(found: Option<&str>) -> Named {
    let Some(found) = found else { return Named::Not };
    match found.find("Handle<") {
        Some(at) => {
            let inner = &found[at + "Handle<".len()..];
            let inner = inner.strip_suffix('>').unwrap_or(inner);
            if uninferred(inner) { Named::Not } else { Named::Handle(inner.to_string()) }
        }
        None => Named::Not,
    }
}

/// Why a method that is there cannot be called, from what `rustc` said of
/// each way of calling it.
fn refusal(call: &clorus::RustCall, type_name: &str, said: &[&Rejected], walked: bool) -> String {
    if call.is_field() && (walked || said.iter().any(|r| r.borrows())) {
        return field_refusal(&format!("{type_name}.{}", call.path));
    }
    if walked || said.iter().any(|r| r.borrows()) {
        return borrowing_refusal(&format!("{type_name}.{}", call.path), walked, true);
    }
    if let Some(open) = said.iter().map(|r| r.open.len()).max().filter(|&n| n > MOST_PROBED) {
        return too_generic(&format!("{type_name}.{}", call.path), open);
    }
    // The last way, the value itself, is the most any call can be given:
    // what stops it is what stops the method.
    let reason = said.iter().rev().find(|r| !r.codes.iter().all(|c| ABSENT.contains(&c.as_str()))).unwrap_or(&said[said.len() - 1]);
    format!("{type_name}.{} cannot be called with {} argument{}: {}", call.path, call.arity, plural(call.arity), reason.said)
}

impl BridgeHost {
    /// The program's handle types, by an expression of each: each a way
    /// of passing a handle to a generic parameter (see `ways::LIKE`), to a
    /// function's as to a method's.
    pub(crate) fn likes(&self) -> Vec<String> {
        self.methods
            .candidates
            .iter()
            .filter(|c| matches!(&c.name, Some(Named::Handle(name)) if !has_lifetimes(name)))
            .map(|c| c.expr.clone())
            .collect()
    }

    /// Settle the program's methods on the types its values can have, by
    /// asking `rustc`, until no call reaches a type not settled yet.
    pub(super) fn settle_methods(&mut self) -> Result<(), String> {
        let methods: Vec<clorus::RustCall> = self.calls.values().filter(|c| c.is_method()).cloned().collect();
        if methods.is_empty() {
            return Ok(());
        }
        let spec = self.function_spec();
        let key = dependencies_key(&spec, &bridge_dir(&self.target), &cargo_toml(&spec, super::Uses::default())?)?;
        // A new reify is a new way of passing an argument: what a generic
        // argument of a method settled before may take, which it is probed
        // again with (see `Settled::may_take_reifies`). One gone, its ways
        // perhaps taken, has all settled again.
        let reified = self.reified_ways();
        if self.methods.key != key || self.methods.reified.iter().any(|way| !reified.contains(way)) {
            self.methods = Methods { key, ..Methods::default() };
        } else {
            self.methods.newer = reified.iter().filter(|way| !self.methods.reified.contains(way)).cloned().collect();
        }
        self.methods.reified = reified;
        let functions = self.function_calls();
        // The types reifies' methods are lent.
        let mut lent = traits::lent_exprs(&self.settled_reifies());
        lent.extend(self.constant_exprs());
        // The calls each type is known to have, by one probe each, whose
        // ways of passing the value are probed next: most types have few of
        // the calls, so few are.
        let mut present: BTreeSet<(String, usize)> = BTreeSet::new();
        // The methods on a type whose value borrows it (`.iter` of a
        // `Vec`): probed again returning their items, walked in the call.
        let mut walking: BTreeSet<(String, usize)> = BTreeSet::new();
        // Said once for each set of types: a set takes three rounds, what
        // its types are, whether a type has a call, and how it is passed.
        let mut announced = None;
        for _ in 0..MOST_ROUNDS * 3 {
            self.methods.add_candidates(&functions, &methods, &lent);
            // A method given what another Rust call returned, probed before
            // that call was settled: probed again with the types it returns.
            let likes_at: BTreeMap<&str, BTreeMap<usize, Vec<String>>> =
                methods.iter().map(|call| (call.symbol.as_str(), self.likes_at(call))).collect();
            for (symbol, by_type) in self.methods.settled.iter_mut() {
                let Some(now) = likes_at.get(symbol.as_str()) else { continue };
                by_type.retain(|k, settled| {
                    let stale = matches!(settled, Settled::Entry { sourced, open, .. } if *sourced != ways::sourced(now, open));
                    if stale {
                        present.insert((symbol.clone(), *k));
                    }
                    !stale
                });
            }
            // A chain (see `clorus::RustCall::chained`) on a type its inner
            // call is settled on: probed, its value used in the call, where
            // the inner call's value borrows, so it was refused; else none,
            // the runtime calling the two in turn.
            for call in methods.iter() {
                let Some(inner) = &call.chained else { continue };
                for k in 0..self.methods.candidates.len() {
                    if self.methods.settled.get(&call.symbol).is_some_and(|s| s.contains_key(&k)) {
                        continue;
                    }
                    match self.methods.settled.get(&inner.symbol).and_then(|s| s.get(&k)) {
                        None => {}
                        Some(Settled::Refused { .. }) if walking.contains(&(inner.symbol.clone(), k)) => {
                            walking.insert((call.symbol.clone(), k));
                        }
                        Some(_) => {
                            self.methods.settled.entry(call.symbol.clone()).or_default().insert(k, Settled::Absent);
                        }
                    }
                }
            }
            let unnamed: Vec<usize> = (0..self.methods.candidates.len()).filter(|k| self.methods.candidates[*k].name.is_none()).collect();
            let settled_inner = |call: &clorus::RustCall, k: usize| {
                call.chained.as_ref().is_none_or(|inner| self.methods.settled.get(&inner.symbol).is_some_and(|s| s.contains_key(&k)))
            };
            let unsettled: Vec<(&clorus::RustCall, usize)> = methods
                .iter()
                .flat_map(|call| (0..self.methods.candidates.len()).map(move |k| (call, k)))
                .filter(|(call, k)| settled_inner(call, *k))
                // Only a type a witness named a handle's has methods
                // settled: most of the values calls return convert to
                // Clorus's own (numbers, strings), and probing their
                // methods before they are named would cost a probe per
                // method on each.
                .filter(|(call, k)| {
                    self.methods.handle_name(*k).is_some()
                        && !self.methods.settled.get(&call.symbol).is_some_and(|s| s.contains_key(k))
                })
                .collect();
            // A call whose closure returns another's value is settled after
            // it, its closure's type known then.
            let settling: BTreeSet<String> = unsettled.iter().map(|(call, _)| call.symbol.clone()).collect();
            let unsettled: Vec<_> = unsettled.into_iter().filter(|(call, _)| !returns::awaits(call, &settling)).collect();
            let (pending, unknown): (Vec<_>, Vec<_>) =
                unsettled.into_iter().partition(|(call, k)| present.contains(&(call.symbol.clone(), *k)));
            if unnamed.is_empty() && unknown.is_empty() && pending.is_empty() {
                // Every type found: a method settled before some were is
                // probed again, as one of them may be what a generic
                // argument takes (gpui's `child` on a `Div`, settled before
                // `Div` was found, given a `Div`).
                let likes = self.likes().len();
                let mut missed = false;
                let mut again = BTreeMap::new();
                // The ways of passing a reify found since: tried once.
                let newer = std::mem::take(&mut self.methods.newer);
                for (symbol, by_type) in self.methods.settled.iter_mut() {
                    by_type.retain(|k, settled| {
                        let missing = settled.missed(likes) || (!newer.is_empty() && settled.may_take_reifies());
                        if missing {
                            present.insert((symbol.clone(), *k));
                            again.insert((symbol.clone(), *k), settled.again(&newer));
                            // Its value borrows what it is called on: the
                            // ways it keeps return its items, as the ways
                            // found now do (`scaled_coords`, generic, of a
                            // `Point`, probed again once a type is found).
                            if matches!(settled, Settled::Entry { returning: Returning::InCall, .. }) {
                                walking.insert((symbol.clone(), *k));
                            }
                            missed = true;
                        }
                        !missing
                    });
                }
                // And the calls whose closures return what those do, whole:
                // the type they return may be another now, whatever types
                // were found since.
                let settling: BTreeSet<String> = again.keys().map(|(symbol, _)| symbol.clone()).collect();
                let dependents = returns::dependents(self.calls.values().filter(|call| call.is_method()), &settling);
                again.retain(|(symbol, _), _| !dependents.contains(symbol));
                for symbol in dependents {
                    if let Some(by_type) = self.methods.settled.get_mut(&symbol) {
                        by_type.retain(|k, settled| {
                            let redo = !matches!(settled, Settled::Absent);
                            if redo {
                                present.insert((symbol.clone(), *k));
                                missed = true;
                            }
                            !redo
                        });
                    }
                }
                self.methods.again.extend(again);
                if !missed {
                    break;
                }
                continue;
            }
            let checking = format!("Rust methods ({} on {} types)", methods.len(), self.methods.candidates.len());
            if announced.as_ref() != Some(&checking) {
                clorus::status::status("Checking", &checking);
                announced = Some(checking);
            }
            let mut probes = BTreeMap::new();
            for k in &unnamed {
                let expr = &self.methods.candidates[*k].expr;
                probes.insert(format!("clorus_witness_t{k}"), witness_source(&format!("clorus_witness_t{k}"), expr));
                if let Some(source) = whole_source(&format!("clorus_witness_t{k}_whole"), expr) {
                    probes.insert(format!("clorus_witness_t{k}_whole"), source);
                }
            }
            for (call, k) in &unknown {
                let name = format!("{}_t{k}_exists", call.symbol);
                probes.insert(name.clone(), exists_source(&name, call, &self.methods.candidates[*k].expr, self.methods.traits_of(&call.symbol, *k)));
            }
            for (call, k) in &pending {
                let returning = if walking.contains(&(call.symbol.clone(), *k)) { Returning::InCall } else { Returning::Kept };
                for receiver in receivers(call) {
                    let name = format!("{}_t{k}_{}", call.symbol, receiver.tag());
                    let expr = &self.methods.candidates[*k].expr;
                    let source = entry_source(&name, call, "?", expr, *receiver, (&[], &[]), returning, false, self.methods.traits_of(&call.symbol, *k));
                    probes.insert(name.clone(), source);
                }
            }
            let rejected = check(&spec, &probes, &self.target)?;
            self.name_candidates(&unnamed, &rejected);
            for (call, k) in unknown {
                let said = rejected.get(&format!("{}_t{k}_exists", call.symbol));
                let absent = said.is_some_and(|r| !r.codes.is_empty() && r.codes.iter().all(|c| ABSENT.contains(&c.as_str())));
                // A method of a trait not in scope: probed again, the trait
                // `rustc` names imported. However `rustc` says it: as no
                // such method (E0599), or as a private one of the type's
                // own the trait's shadows (chrono's `NaiveDate::year`).
                // The first it names: those it names are each implemented,
                // and two imported make the call ambiguous (sha2's
                // `update`, of `Digest` and of `Update`).
                let imports = said.map(|r| r.imports.clone()).unwrap_or_default();
                if !imports.is_empty() && self.methods.traits_of(&call.symbol, k).is_empty() {
                    self.methods.traits.entry(call.symbol.clone()).or_default().insert(k, imports[..1].to_vec());
                } else if absent {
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
                let walked = walking.contains(&(call.symbol.clone(), k));
                let returning = if walked { Returning::InCall } else { Returning::Kept };
                let settled = if let Some(at) = said.iter().position(Option::is_none) {
                    Settled::Entry { receiver: receivers(call)[at], open: Vec::new(), types: vec![Vec::new()], returning, sourced: Vec::new(), tried: None }
                } else {
                    let said: Vec<&Rejected> = said.into_iter().flatten().collect();
                    // Its value borrows: probed next returning its items.
                    // Not one of Clojure's functions on Rust values (`seq`'s
                    // `items`), each of which falls back to its own way
                    // when refused (moving an iterator into a lazy seq).
                    if !walked && !call.is_clojure_function() && said.iter().any(|r| r.borrows()) {
                        walking.insert((call.symbol.clone(), k));
                        continue;
                    }
                    if said.iter().all(|r| r.codes.iter().all(|c| ABSENT.contains(&c.as_str()))) {
                        Settled::Absent
                    } else if said.iter().any(|r| !r.passed().is_empty() && r.open.len() <= MOST_PROBED) {
                        to_probe.push((call.clone(), k, said.iter().map(|r| (*r).clone()).collect::<Vec<_>>()));
                        continue;
                    } else {
                        cannot_settle(call, refusal(call, &type_name, &said, walked), &self.calls)
                    }
                };
                self.methods.again.remove(&(call.symbol.clone(), k));
                self.methods.settled.entry(call.symbol.clone()).or_default().insert(k, settled);
            }
            if !to_probe.is_empty() {
                self.probe_methods(&spec, &to_probe, &mut walking)?;
            }
        }
        Ok(())
    }

    /// Name `unnamed` candidates by what their witnesses' errors say; a
    /// type an earlier candidate is already is not one again. A tuple is
    /// returned as a vector of its items: its items are candidates, it is
    /// none.
    fn name_candidates(&mut self, unnamed: &[usize], rejected: &BTreeMap<String, Rejected>) {
        for k in unnamed {
            let found = rejected.get(&format!("clorus_witness_t{k}")).and_then(|r| r.found.as_deref());
            let whole = !rejected.contains_key(&format!("clorus_witness_t{k}_whole"));
            let mut name = if whole { named(found) } else { Named::Not };
            if self.methods.candidates[*k].in_call == InCall::Deref {
                self.methods.candidates[*k].passes = matches!(&name, Named::Handle(type_name) if !has_lifetimes(type_name));
                self.methods.candidates[*k].name = Some(Named::Not);
                continue;
            }
            self.methods.candidates[*k].borrows = matches!(&name, Named::Handle(type_name) if has_lifetimes(type_name));
            if let Named::Handle(type_name) = &name {
                if let Some(items) = tuple_items(type_name) {
                    let expr = self.methods.candidates[*k].expr.clone();
                    let in_call = match self.methods.candidates[*k].in_call {
                        InCall::No => InCall::No,
                        InCall::Value | InCall::Item | InCall::Deref => InCall::Item,
                    };
                    for i in 0..items {
                        let item = format!("(clorus_interop::returned_type!({expr})).{i}");
                        if !self.methods.candidates.iter().any(|c| c.expr == item) {
                            self.methods.candidates.push(Candidate { expr: item, name: None, of: None, in_call, from: Some((*k, String::new())), borrows: false, passes: false });
                        }
                    }
                    // Its call returns its items as a vector: a generic
                    // function's adapter, made when it was probed, is made
                    // again; a method's is made from the call at each build.
                    if let Some(call) = self.methods.candidates[*k].of.clone().and_then(|symbol| self.calls.get_mut(&symbol)) {
                        if !call.tuple {
                            call.tuple = true;
                            let symbol = call.symbol.clone();
                            self.resolved.remove(&symbol);
                        }
                    }
                    name = Named::Not;
                }
            }
            name = match (self.methods.candidates[*k].in_call, name) {
                (InCall::Value, _) => Named::Not,
                (InCall::Item, Named::Handle(type_name)) if has_lifetimes(&type_name) => Named::Not,
                (_, name) => name,
            };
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
    /// A method in `walking` is probed returning its items (its value
    /// borrows); one whose every way `rustc` refuses for borrowing is added
    /// and probed again so.
    fn probe_methods(
        &mut self,
        spec: &BridgeSpec,
        methods: &[(clorus::RustCall, usize, Vec<Rejected>)],
        walking: &mut BTreeSet<(String, usize)>,
    ) -> Result<(), String> {
        let reified = self.reified_ways();
        let data = Uses::in_target(&self.target).serde;
        // How each method's arguments may be passed, by each way of passing
        // the value it is called on.
        let passings: Vec<Vec<Passing>> =
            methods.iter().map(|(call, _, said)| said.iter().map(|rejected| self.passing_for(call, rejected, &reified, data)).collect()).collect();
        // How each way is had: checked, or, for a method probed again,
        // kept or left refused (see `Again`).
        let likes = self.likes();
        let way = |call: &clorus::RustCall, k: usize, receiver: Receiver, types: &[String]| {
            self.methods.again.get(&(call.symbol.clone(), k)).map_or(Way::Checked, |again| again.way(receiver, types, &likes))
        };
        // Each way a generic argument may be passed, first on its own: the
        // method called on a value of its type, the argument so and the
        // others left for `rustc` to infer, never an adapter. A combination
        // passing one `rustc` refuses so is refused with it, unprobed: most
        // ways are not what a generic argument takes (gpui's `px` takes
        // `Into<DefiniteLength>`, of the program's hundreds of types and
        // closures returning each), and an adapter costs `rustc` many times
        // what a call does. An argument passed as a copy has no ways.
        let mut alone = BTreeMap::new();
        for ((call, k, said), passing) in methods.iter().zip(&passings) {
            let of = returned_of(&self.methods.candidates[*k].expr);
            let uses = in_scope(self.methods.traits_of(&call.symbol, *k));
            for ((receiver, rejected), passing) in receivers(call).iter().zip(said).zip(passing) {
                let open = rejected.passed();
                if open.is_empty() || rejected.open.len() > MOST_PROBED {
                    continue;
                }
                for i in open.iter().filter(|i| !passing.copied.contains(i)) {
                    for (j, (_, ty)) in ways_at(*i, passing).into_iter().enumerate() {
                        let name = way_alone(&call.symbol, *k, *receiver, *i, j);
                        let args = with_hints(call, &[*i], typed_arguments(call.arity, &[*i], &[ty.as_str()]), true);
                        let target = call.applied_on(&receiver.typed(call, &of), &args, true);
                        alone.insert(name.clone(), probe_fn(&name, call, &format!("{uses}let _ = {target};")));
                    }
                }
            }
        }
        let alone = if alone.is_empty() { BTreeMap::new() } else { check(spec, &alone, &self.target)? };
        // Why each combination left unprobed is refused, by its probe's name.
        let mut unprobed: BTreeMap<String, Rejected> = BTreeMap::new();
        let mut probes = BTreeMap::new();
        for ((call, k, said), passing) in methods.iter().zip(&passings) {
            let expr = &self.methods.candidates[*k].expr;
            let returning = if walking.contains(&(call.symbol.clone(), *k)) { Returning::InCall } else { Returning::Kept };
            for ((receiver, rejected), passing) in receivers(call).iter().zip(said).zip(passing) {
                let open = rejected.passed();
                if open.is_empty() || rejected.open.len() > MOST_PROBED {
                    continue;
                }
                // The ways `rustc` refused on their own, by argument.
                let refused_alone: BTreeMap<(usize, String), &Rejected> = open
                    .iter()
                    .flat_map(|i| ways_at(*i, passing).into_iter().enumerate().map(move |(j, (_, ty))| (*i, j, ty)))
                    .filter_map(|(i, j, ty)| alone.get(&way_alone(&call.symbol, *k, *receiver, i, j)).filter(|said| rules_out(said)).map(|said| ((i, ty), said)))
                    .collect();
                for (i, (_, types)) in combinations(&open, passing).into_iter().enumerate() {
                    if way(call, *k, *receiver, &types) != Way::Checked {
                        continue;
                    }
                    let name = format!("{}_t{k}_{}_c{i}", call.symbol, receiver.tag());
                    if let Some(said) = open.iter().zip(&types).find_map(|(i, ty)| refused_alone.get(&(*i, ty.clone()))) {
                        // Why, and nothing of the arguments it left to infer.
                        let why = Rejected {
                            open: BTreeSet::new(),
                            copied: BTreeSet::new(),
                            statics: BTreeSet::new(),
                            wrapped: BTreeMap::new(),
                            pointers: BTreeMap::new(),
                            more_collections: false,
                            ..(*said).clone()
                        };
                        unprobed.insert(name, why);
                        continue;
                    }
                    let types: Vec<Vec<String>> = vec![types];
                    probes.insert(name.clone(), entry_source(&name, call, "?", expr, *receiver, (&open, &types), returning, false, self.methods.traits_of(&call.symbol, *k)));
                }
            }
        }
        let mut refused = check(spec, &probes, &self.target)?;
        refused.extend(unprobed);
        // Those no way settles whose probes found more arguments to settle.
        let mut wider = Vec::new();
        for ((call, k, said), passing) in methods.iter().zip(&passings) {
            let type_name = self.methods.handle_name(*k).unwrap_or("?").to_string();
            let walked = walking.contains(&(call.symbol.clone(), *k));
            let returning = if walked { Returning::InCall } else { Returning::Kept };
            let mut settled = None;
            // Whether a probe was refused for its value borrowing.
            let mut borrowed = false;
            for ((receiver, rejected), passing) in receivers(call).iter().zip(said).zip(passing) {
                let open = rejected.passed();
                if open.is_empty() || rejected.open.len() > MOST_PROBED {
                    continue;
                }
                // Each way and whether it was taken: as checked, or before.
                let tried: Vec<(Option<&Rejected>, bool, Vec<String>)> = combinations(&open, passing)
                    .into_iter()
                    .enumerate()
                    .map(|(i, (_, types))| {
                        let refusal = refused.get(&format!("{}_t{k}_{}_c{i}", call.symbol, receiver.tag()));
                        let taken = match way(call, *k, *receiver, &types) {
                            Way::Checked => refusal.is_none(),
                            Way::Kept => true,
                            Way::Refused => false,
                        };
                        (refusal, taken, types)
                    })
                    .collect();
                borrowed |= tried.iter().any(|(refusal, _, _)| refusal.is_some_and(Rejected::borrows));
                let types: Vec<Vec<String>> = tried.iter().filter(|(_, taken, _)| *taken).map(|(_, _, types)| types.clone()).collect();
                if !types.is_empty() {
                    let sourced = ways::sourced(&passing.likes_at, &open);
                    settled = Some(Settled::Entry { receiver: *receiver, open, types, returning, sourced, tried: Some(passing.likes.len()) });
                    break;
                }
            }
            // Its value borrows: probed again returning its items (as in
            // `settle_methods`, never one of Clojure's functions).
            if settled.is_none() && borrowed && !walked && !call.is_clojure_function() {
                walking.insert((call.symbol.clone(), *k));
                wider.push((call.clone(), *k, said.clone()));
                continue;
            }
            if settled.is_none() {
                // Probed again with the arguments the probes found.
                let widened: Vec<Option<Rejected>> = receivers(call)
                    .iter()
                    .zip(said)
                    .map(|(receiver, rejected)| {
                        let tag = format!("{}_t{k}_{}_c", call.symbol, receiver.tag());
                        rejected.widened(refused.iter().filter(|(name, _)| name.strip_prefix(&tag).is_some_and(|i| i.parse::<usize>().is_ok())).map(|(_, r)| r))
                    })
                    .collect();
                if widened.iter().any(Option::is_some) {
                    let said: Vec<Rejected> = widened.into_iter().zip(said).map(|(wider, rejected)| wider.unwrap_or_else(|| rejected.clone())).collect();
                    wider.push((call.clone(), *k, said));
                    continue;
                }
                // Probed again passing collections as more types, once.
                let more: Vec<Option<Rejected>> =
                    said.iter().zip(passing).map(|(rejected, passing)| rejected.with_more_collections(&rejected.passed(), passing)).collect();
                if more.iter().any(Option::is_some) {
                    let said: Vec<Rejected> = more.into_iter().zip(said).map(|(more, rejected)| more.unwrap_or_else(|| rejected.clone())).collect();
                    wider.push((call.clone(), *k, said));
                    continue;
                }
            }
            let settled = settled.unwrap_or_else(|| {
                let message = if call.is_field() && (walked || borrowed) {
                    field_refusal(&format!("{type_name}.{}", call.path))
                } else if walked || borrowed {
                    borrowing_refusal(&format!("{type_name}.{}", call.path), walked, true)
                } else {
                    format!(
                        "{type_name}.{} cannot be called with {} argument{}: no kind of value Clorus passes is one it takes",
                        call.path,
                        call.arity,
                        plural(call.arity)
                    )
                };
                let tried = passing.first().map(|p| p.likes.len());
                match cannot_settle(call, message, &self.calls) {
                    Settled::Refused { message, .. } => Settled::Refused { message, tried },
                    other => other,
                }
            });
            self.methods.settled.entry(call.symbol.clone()).or_default().insert(*k, settled);
        }
        // Probed again: settled, or probed again whole, with more arguments
        // or returning its items.
        for (call, k, _) in methods {
            self.methods.again.remove(&(call.symbol.clone(), *k));
        }
        // Each time with more arguments, at most as many times as a call
        // has arguments.
        if !wider.is_empty() {
            return self.probe_methods(spec, &wider, walking);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_value_used_in_its_call_gives_its_output_its_tuple_and_its_items() {
        let [output, value, item] = in_call_exprs("ac.find_iter(text)");
        assert_eq!(output.expr, "clorus_interop::output_of(ac.find_iter(text))");
        assert_eq!(output.in_call, InCall::No, "a future's output borrows nothing");
        assert_eq!(value.expr, "ac.find_iter(text)");
        assert_eq!(value.in_call, InCall::Value, "only its tuple's items are types");
        assert_eq!(item.expr, "clorus_interop::item_of(clorus_interop::returned_type!(ac.find_iter(text)))");
        assert_eq!(item.in_call, InCall::Item, "a type when it borrows nothing");
    }


    #[test]
    fn a_method_probed_again_checks_only_ways_passing_a_type_found_since() {
        let like = |e: &str| format!("{LIKE}{e}");
        let likes: Vec<String> = ["point()", "div()", "badge()"].map(String::from).to_vec();
        // Tried with the first two; took a `Point`, called on `&mut`.
        let again = Again { since: 2, receiver: Some(Receiver::Exclusive), kept: vec![vec![like("point()")]], newer: Vec::new() };
        let exclusive = |types: &[String]| again.way(Receiver::Exclusive, types, &likes);
        assert_eq!(exclusive(&[like("point()")]), Way::Kept, "taken before, not checked again");
        assert_eq!(exclusive(&[like("div()")]), Way::Refused, "refused before, with no type since");
        assert_eq!(exclusive(&["&str".to_string()]), Way::Refused);
        assert_eq!(exclusive(&[like("badge()")]), Way::Checked, "a type found since");
        assert_eq!(exclusive(&["i64".to_string(), like("badge()")]), Way::Checked);
        // Called on `&`, it took nothing (`&mut` came after): not kept.
        assert_eq!(again.way(Receiver::Shared, &[like("point()")], &likes), Way::Refused);
        assert_eq!(again.way(Receiver::Shared, &[like("badge()")], &likes), Way::Checked);
        // Not counted before: every way passing a type is checked.
        let whole = Settled::Entry {
            receiver: Receiver::Shared,
            open: vec![1],
            types: Vec::new(),
            returning: Returning::Kept,
            sourced: Vec::new(),
            tried: None,
        }
        .again(&[]);
        assert_eq!(whole.way(Receiver::Shared, &[like("point()")], &likes), Way::Checked);
    }

    #[test]
    fn a_method_settled_before_a_reify_was_found_is_tried_with_it_only() {
        let like = |e: &str| format!("{LIKE}{e}");
        let likes: Vec<String> = ["point()", "div()"].map(String::from).to_vec();
        let tool = traits::ways(&["geo::Tool".to_string()]);
        let gauge = traits::ways(&["geo::Gauge".to_string()]);
        let entry = |open: Vec<usize>| Settled::Entry {
            receiver: Receiver::Shared,
            open,
            types: vec![vec![tool[0].clone()]],
            returning: Returning::Kept,
            sourced: Vec::new(),
            tried: Some(2),
        };
        assert!(entry(vec![1]).may_take_reifies(), "a generic argument");
        assert!(!entry(Vec::new()).may_take_reifies(), "no generic argument a reify could be");
        assert!(!Settled::Absent.may_take_reifies(), "no such method, whatever is passed");
        // Tried with every type, and `Tool`'s reifies; `Gauge`'s found since.
        let again = entry(vec![1]).again(&gauge);
        assert_eq!(again.way(Receiver::Shared, &[tool[0].clone()], &likes), Way::Kept, "taken before");
        assert_eq!(again.way(Receiver::Shared, &[like("div()")], &likes), Way::Refused, "refused before");
        assert_eq!(again.way(Receiver::Shared, &[gauge[0].clone()], &likes), Way::Checked, "a reify found since");
    }

    #[test]
    fn a_method_settled_before_a_type_was_found_is_tried_with_it() {
        let entry = |open: Vec<usize>, tried| Settled::Entry {
            receiver: Receiver::Taken,
            open,
            types: vec![vec!["String".to_string()]],
            returning: Returning::Kept,
            sourced: Vec::new(),
            tried,
        };
        // `child` on a `Div`, tried with the 1 type found then, of 5 now.
        assert!(entry(vec![1], Some(1)).missed(5));
        assert!(!entry(vec![1], Some(5)).missed(5), "tried with every one");
        assert!(!entry(Vec::new(), Some(1)).missed(5), "no generic argument a type could be");
        assert!(entry(vec![1], None).missed(5), "kept from before they were counted");
        let refused = |tried| Settled::Refused { message: "no".into(), tried };
        assert!(refused(Some(2)).missed(5));
        assert!(!refused(None).missed(5), "refused for what no type changes");
        assert!(!Settled::Absent.missed(5));
    }

    #[test]
    fn a_chain_applies_a_method_as_many_times_as_the_program_calls_it() {
        let candidate = |expr: &str, from: Option<(usize, &str)>| Candidate {
            expr: expr.to_string(),
            name: None,
            of: None,
            in_call: InCall::No,
            from: from.map(|(k, m)| (k, m.to_string())),
            borrows: false,
            passes: false,
        };
        let mut id = clorus::RustCall::method("id", 1);
        let flex = clorus::RustCall::method("flex", 0);
        // A `Div`, its `id`'s `Stateful<Div>`, and that one's.
        let methods = Methods {
            candidates: vec![
                candidate("div()", None),
                candidate("div().id(x)", Some((0, &id.symbol))),
                candidate("div().id(x).flex()", Some((1, &flex.symbol))),
                candidate("div().id(x).flex().id(x)", Some((2, &id.symbol))),
            ],
            ..Methods::default()
        };
        id.sites = 1;
        assert!(methods.reaches(&id, 0), "the one call, on a Div");
        assert!(!methods.reaches(&id, 2), "a second needs a second place calling it, whatever is between");
        id.sites = 2;
        assert!(methods.reaches(&id, 2));
        assert!(!methods.reaches(&id, 3));
        // Not counted (Clojure's functions on Rust values): no bound.
        id.sites = 0;
        assert!(methods.reaches(&id, 3));
    }

    #[test]
    fn an_expression_rustc_may_not_type_whole_is_checked_without_the_witness_error() {
        let lent = "{ let lent = clorus_interop::lent_slot(); let _ = || app.open_window(clorus_interop::never::<Opts>(), move |x1, x2| { clorus_interop::lend_type(lent, x2); clorus_interop::never() }); clorus_interop::lent_type(lent) }";
        let whole = whole_source("w_whole", lent).expect("a bare never() is checked whole");
        assert!(whole.contains("let _ = clorus_interop::type_of("), "{whole}");
        assert!(!whole.contains("let _: ()"), "no error of its own: {whole}");
        // Every never() typed: nothing left to infer.
        assert_eq!(whole_source("w_whole", "geo::Point::new(clorus_interop::never::<i64>())"), None);
    }

    #[test]
    fn a_lent_value_is_asked_what_it_derefs_to() {
        let lent = "{ let lent = clorus_interop::lent_slot(); let _ = || g::with_scope(move |x1| { clorus_interop::lend_type(lent, x1); 0 }); clorus_interop::lent_type(lent) }";
        let deref = deref_candidate(lent);
        assert_eq!(deref.in_call, InCall::Deref);
        assert_eq!(deref.from, None, "never a method's value, so never one that borrows from it");
        assert_eq!(lent_of_deref(&deref.expr), Some(lent));
        assert_eq!(lent_of_deref(lent), None);
    }

    #[test]
    fn only_a_lifetime_that_borrows_is_one() {
        assert!(has_lifetimes("Context<'_, V>"));
        assert!(has_lifetimes("Ref<'a, T>"));
        assert!(!has_lifetimes("Streamed<impl Stream<Item = Greeter> + Send + 'static>"));
        assert!(has_lifetimes("Pair<&'static str, Iter<'a, u8>>"), "one that borrows among them");
        assert!(!has_lifetimes("Vec<i64>"));
    }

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
        let calls = BTreeMap::new();
        assert_eq!(cannot_settle(of(clorus_interop::clojure::COUNT), "no".into(), &calls), Settled::Absent);
        assert_eq!(cannot_settle(&method, "no".into(), &calls), Settled::Refused { message: "no".into(), tried: None });
    }

    #[test]
    fn whether_a_type_has_a_call_is_one_line_letting_rust_borrow_as_it_needs() {
        let call = clorus::RustCall::method("dist", 1);
        let source = exists_source("p", &call, "geo::Point::new(clorus_interop::never())", &[]);
        // Through `receiver!`, so a stream value has its stream's methods.
        assert!(
            source.contains("clorus_interop::receiver!(&mut clorus_interop::type_of(|| clorus_interop::returned_type!(geo::Point::new(clorus_interop::never())))).dist(clorus_interop::never());"),
            "{source}"
        );
        assert!(!source.contains("receiver."), "no value is locked: {source}");
        // One of Clojure's functions is the value's own: `seq`'s step is
        // the stream value's, not its stream's.
        let functions = clorus::RustCall::clojure_functions();
        let next = functions.iter().find(|c| c.method.as_deref() == Some(clorus_interop::clojure::NEXT)).expect("seq's step");
        let step = exists_source("p", next, "geo::Point::new(clorus_interop::never())", &[]);
        assert!(!step.contains("receiver!"), "{step}");
    }

    #[test]
    fn a_witness_names_a_handle_and_nothing_else() {
        assert_eq!(named(Some("Handle<Point>")), Named::Handle("Point".into()));
        assert_eq!(named(Some("clorus_interop::dispatch::Handle<HashMap<String, i64>>")), Named::Handle("HashMap<String, i64>".into()));
        assert_eq!(named(Some("Converted")), Named::Not);
        assert_eq!(named(None), Named::Not);
        assert_eq!(named(Some("Handle<Context<'_, Reified>>")), Named::Handle("Context<'_, Reified>".to_string()));
        assert_eq!(named(Some("Handle<Context<'_, _>>")), Named::Not);
    }

    #[test]
    fn an_entry_passes_the_value_as_its_receiver_says() {
        let call = clorus::RustCall::method("scale-by", 1);
        let source = entry_source("e", &call, "Point", "geo::origin()", Receiver::Exclusive, (&[], &[]), Returning::Kept, false, &[]);
        assert!(source.contains("clorus_interop::receiver!((&mut *receiver.write()?)).scale_by("), "{source}");
        assert!(source.contains("let a1 = *args.add(0);"), "{source}");
        assert!(source.contains("clorus_interop::Arg::new(a1, 1, \"Point.scale_by\")"), "{source}");
        assert!(!source.contains("clorus_contract_refuses"), "{source}");
        // With contracts, the method is checked against them as it is called.
        let guarded = entry_source("e", &call, "Point", "geo::origin()", Receiver::Exclusive, (&[], &[]), Returning::Kept, true, &[]);
        assert!(
            guarded.contains("crate::clorus_contract_refuses(clorus_interop::type_name_of(|| clorus_interop::returned_type!(geo::origin())), \"scale_by\")"),
            "{guarded}"
        );
    }

    #[test]
    fn a_tuple_type_names_its_items() {
        assert_eq!(tuple_items("(tokio::sync::mpsc::Sender<i64>, tokio::sync::mpsc::Receiver<i64>)"), Some(2));
        assert_eq!(tuple_items("(HashMap<String, i64>, (u8, u8), [u8; 4])"), Some(3));
        assert_eq!(tuple_items("(geo::Point,)"), Some(1));
        assert_eq!(tuple_items("geo::Point"), None);
        assert_eq!(tuple_items("()"), None);
        assert_eq!(tuple_items("(A, B, C, D, E, F, G)"), None, "longer than returned! makes a vector of");
    }
}
