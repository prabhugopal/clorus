//! Calls into Rust through the bridge (see docs/RUST_INTEROP.md): each kind
//! of call a program makes, such as `(Uuid/new-v4)` after
//! `(:rust [uuid::Uuid :as Uuid])`, compiles to a call of its adapter, a
//! Rust function the bridge library exports under a name derived from the
//! call. The compiler records each adapter it calls; the program's host
//! (the CLI) builds them into the bridge, through the hook it installs,
//! before code calling them runs.
//!
//! An adapter takes the call's arguments as Clorus values, borrowed, and
//! returns a Clorus value it owns, or an exception, as a runtime function
//! does: the call compiles as one.
//!
//! A method call, `(.to-string id)`, compiles as any is (the runtime finds
//! the method on the value it is called on, as Clojure's reflection does);
//! the compiler records it too, so the bridge registers the method for each
//! Rust type the program's values can have that has it.

use super::*;

/// The prefix an alias's target has when the alias names a Rust path
/// (`Uuid` -> `rust::uuid::Uuid`) rather than a Clorus namespace.
pub(super) const RUST_PATH_PREFIX: &str = "rust::";

/// A kind of call into Rust: what its adapter is generated from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct RustCall {
    /// The adapter's exported name.
    pub symbol: String,
    /// The Rust function called, as a path (`uuid::Uuid::new_v4`).
    pub path: String,
    /// How many arguments it is called with (for a method, besides the
    /// value it is called on).
    pub arity: usize,
    /// For a method call, the name the program calls it by (`to-string`),
    /// which the runtime finds it by; `path` is then its Rust name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Generic arguments the program gives (`:types [String i64]`), as Rust
    /// types.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    /// Its arguments (from 1) that are functions whose code does not say
    /// what they return: what the bridge says to hint, should the call's
    /// types be what Rust cannot tell without it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untold: Vec<usize>,
    /// Its arguments (from 1) hinted a Rust type (`(zip ^"Vec<i64>" xs
    /// ys)`), with the type: each passed as that type, so `rustc` infers a
    /// generic parameter from it and the argument is never probed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hinted: Vec<(usize, String)>,
    /// Its arguments (from 1) whose kind of value the code says, being
    /// literals (`(zip [1 2] ["a"])`), with the kind (see `known_kind`):
    /// each passed only as a value of that kind is, the ways of passing
    /// other kinds never tried.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known: Vec<(usize, String)>,
    /// Whether they go on the function rather than its type: what the
    /// bridge settles when `rustc` rejects them on the type.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generics_on_function: bool,
    /// Whether its value borrows what it is given, so it is used during
    /// the call: a future awaited, an iterator's items walked (see
    /// `clorus_interop::returned_in_call!`). What the bridge settles when
    /// `rustc` says the value borrows.
    #[serde(default, alias = "returns_items", skip_serializing_if = "std::ops::Not::not")]
    pub in_call: bool,
    /// Whether its value is a tuple, returned as a vector of its items
    /// (see `clorus_interop::returned!`'s `tuple:`). What the bridge settles
    /// when it names the value's type.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tuple: bool,
    /// For a function of a type that comes from a trait not in scope
    /// (`StdRng::seed_from_u64`, of rand's `SeedableRng`), the trait:
    /// called as `<StdRng as rand::SeedableRng>::seed_from_u64`. What the
    /// bridge settles when `rustc` names the trait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// For a function written in Rust in the program (`rust/defn`), its
    /// item: the bridge holds it in the module `path` names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// For a `reify` of a Rust trait (`path`), the methods it defines: each
    /// one's name as the program writes it and its arity besides the value
    /// itself. The bridge implements the trait for such values with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reified: Vec<(String, usize)>,
    /// For such a `reify`, the Rust type of a method's value where a hint
    /// gives it (`(^Div render [this ...] ...)`), by the method's name: what
    /// a method returning `impl Trait` returns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<(String, String)>,
    /// Whether this is the function at `path` as a value (`(map g/f xs)`),
    /// not a call of it: its adapter returns a Clorus function, of the
    /// arity `rustc` says it has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value: bool,
    /// What the closures among its arguments return, where the program's
    /// code says: a call with such closures is one of its own, with its own
    /// adapter, as the types it settles on depend on them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returns: Vec<ClosureReturn>,
    /// For a method, how many places in the program call it (0: not
    /// counted, as for Clojure's functions on Rust values): a chain of
    /// values can apply it at most so many times, which bounds the types
    /// the bridge looks for its methods on (gpui's `id` makes a
    /// `Stateful<Div>` of a `Div`, and of that a `Stateful<Stateful<Div>>`,
    /// without end, where a program calling it once makes only the first).
    /// Not part of what makes the call: a call settled is the same call
    /// made in more places.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sites: usize,
    /// For `(.outer (.inner target ...) ...)`, a chain of two method
    /// calls: the inner call's adapter. The chain is the outer call with
    /// the inner one's arguments first, settled only on the types whose
    /// inner method returns a value borrowing what it was called on or
    /// given, which the two then use in one call (regex's
    /// `(.as-str (.find re text))`): the runtime calls the two one after
    /// the other on any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chained: Option<Chained>,
}

/// The inner call of a chain of method calls (see `RustCall::chained`): a
/// method call, or a chain itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Chained {
    /// Its adapter.
    pub symbol: String,
    /// The Rust name of its method (its last one, of a chain).
    pub path: String,
    /// The name the program calls that method by.
    pub name: String,
    /// How many arguments that method takes.
    pub arity: usize,
    /// For a chain, its own inner call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inner: Option<Box<Chained>>,
}

impl Chained {
    /// How many arguments it takes in all: the chain's first ones.
    pub fn arity_in_all(&self) -> usize {
        self.arity + self.inner.as_ref().map_or(0, |inner| inner.arity_in_all())
    }

    /// It called on `receiver` with `args`, as Rust code: a chain's
    /// `Result` unwrapped, in code returning one.
    fn applied_on(&self, receiver: &str, args: &[String]) -> String {
        match &self.inner {
            None => format!("{receiver}.{}({})", self.path, args.join(", ")),
            Some(inner) => {
                let (first, rest) = args.split_at(inner.arity_in_all().min(args.len()));
                format!(
                    "clorus_interop::chained!({}, {:?}, |value| value.{}({}))?",
                    inner.applied_on(receiver, first),
                    self.name,
                    self.path,
                    rest.join(", ")
                )
            }
        }
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// What a closure literal the program passes to Rust returns, where its
/// code says: the Rust type the bridge gives the closure's value, for a
/// generic type only that value settles (`V` of gpui's `open_window`,
/// whose closure returns an `Entity<V>`), which `rustc` then infers as it
/// does from a Rust closure's body.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ClosureReturn {
    /// Which argument the closure is, from 1.
    pub arg: usize,
    /// How many parameters it has.
    pub params: usize,
    pub returned: Returned,
}

/// The value a closure returns, as its last form, or its hint, says.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Returned {
    /// A value of a type of the program's that implements Rust traits
    /// (`(Hello. "x")`, of a `deftype` implementing `gpui::Render`): the
    /// adapters of its reifies (`clorus_rt_...`), one per trait.
    Reified(Vec<String>),
    /// The value of a Rust call: its adapter.
    Call(String),
    /// A Rust type a hint on the closure names (`(fn ^Div [cx] ...)`).
    Type(String),
}

impl ClosureReturn {
    /// What tells it apart in the call's name.
    fn key(&self) -> String {
        let returned = match &self.returned {
            Returned::Reified(symbols) => format!("reify {}", symbols.join(" ")),
            Returned::Call(symbol) => format!("call {symbol}"),
            Returned::Type(ty) => format!("type {ty}"),
        };
        format!("{}/{} {returned}", self.arg, self.params)
    }
}

/// What tells a collection's kind apart from its items' in `known`:
/// `Collected:Long`, a collection of integers; `Collected:`, an empty one.
pub const COLLECTED_KIND: &str = "Collected:";

/// What marks an argument in `known` as the value a Rust call returned,
/// by the call's adapter: `Returned:clorus_rs_…`. It may be a handle of
/// the type that call returns, so a generic parameter is passed one of
/// those besides the ways of any value (see `CodeGen::value_source`).
pub const RETURNED_KIND: &str = "Returned:";

/// The kind of a function (see `Known::Callable`), as the bridge's
/// closure ways name what they take.
pub const CALLABLE_KIND: &str = "Callable";

/// A kind of value that is not a collection, as the runtime names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scalar {
    Long,
    Double,
    String,
    Bool,
}

/// The kind of value an expression is whenever its code runs, where the
/// compiler can tell: a scalar, or a vector or set whose items are all of
/// one scalar kind (`None`: an empty one); a function (an `fn` form,
/// which Rust takes only as a closure); or what a Rust call returned, by
/// its place in `CodeGen::returned_calls`. Its text is as `RustCall::known`
/// holds it (see `CodeGen::known_text`): `Long`, `Collected:Long`,
/// `Collected:`, `Callable`, `Returned:clorus_rs_…`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Known {
    Scalar(Scalar),
    Collected(Option<Scalar>),
    Callable,
    Returned(usize),
}

impl std::fmt::Display for Scalar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Scalar::Long => "Long",
            Scalar::Double => "Double",
            Scalar::String => "String",
            Scalar::Bool => "Bool",
        })
    }
}


impl From<Prim> for Scalar {
    fn from(prim: Prim) -> Self {
        match prim {
            Prim::Long => Scalar::Long,
            Prim::Double => Scalar::Double,
            Prim::Boolean => Scalar::Bool,
        }
    }
}

impl<'ctx> CodeGen<'ctx> {
    /// The kind of value `expr` is whenever it runs here (see `Known`):
    /// a literal's; a local's, as it was bound (see `Local::known`); what
    /// the compiler proves a long, a double or a boolean (an unboxed local,
    /// a `^long` parameter, arithmetic on them); a vector or set of items
    /// all of one such kind. None for anything else, whose kind only running
    /// it tells, and for a hinted value, its hint saying more.
    pub(super) fn known_kind(&self, expr: &Expr) -> Option<Known> {
        match expr {
            Expr::Vector(items) | Expr::Set(items) => {
                let kinds: Vec<Scalar> = items.iter().map(|item| self.known_scalar(item)).collect::<Option<_>>()?;
                match kinds.split_first() {
                    None => Some(Known::Collected(None)),
                    Some((first, rest)) if rest.iter().all(|k| k == first) => Some(Known::Collected(Some(*first))),
                    Some(_) => None,
                }
            }
            Expr::Symbol(name) => {
                let local = self.variables.get(name)?;
                local
                    .known
                    .or_else(|| local.prim.map(|prim| Known::Scalar(prim.into())))
                    .or_else(|| local.array.map(|elem| Known::Collected(Some(elem.prim().into()))))
            }
            Expr::Fn { .. } => Some(Known::Callable),
            // An array, as a vector of its items is (`(byte-array [1 2])`).
            Expr::Call { .. } if let Some(items) = self.array_items(expr) => Some(Known::Collected(Some(items.into()))),
            _ => self.known_scalar(expr).map(Known::Scalar),
        }
    }

    /// `known_kind`, where it is a scalar.
    fn known_scalar(&self, expr: &Expr) -> Option<Scalar> {
        match expr {
            Expr::Long(_) => Some(Scalar::Long),
            Expr::Double(_) => Some(Scalar::Double),
            Expr::String(_) => Some(Scalar::String),
            Expr::Bool(_) => Some(Scalar::Bool),
            Expr::Symbol(_) => match self.known_kind(expr)? {
                Known::Scalar(kind) => Some(kind),
                Known::Collected(_) | Known::Callable | Known::Returned(_) => None,
            },
            Expr::Hinted { .. } | Expr::Vector(_) | Expr::Set(_) => None,
            _ => match self.ty(expr) {
                Ty::Prim(prim) => Some(prim.into()),
                Ty::Object | Ty::Never => None,
            },
        }
    }

    /// `known` as `RustCall::known` holds it.
    fn known_text(&self, known: Known) -> String {
        match known {
            Known::Scalar(kind) => kind.to_string(),
            Known::Collected(None) => COLLECTED_KIND.to_string(),
            Known::Collected(Some(kind)) => format!("{COLLECTED_KIND}{kind}"),
            Known::Callable => CALLABLE_KIND.to_string(),
            Known::Returned(at) => format!("{RETURNED_KIND}{}", self.returned_calls[at]),
        }
    }

    /// What `known_kind` tells of each of `args`, by position from 1, for
    /// `RustCall::knowing`; else, with `sources`, the Rust call its value
    /// is, when it is one (see `value_source`). After `args` are compiled,
    /// so their own Rust calls are.
    ///
    /// A method is told no sources: its generic arguments are passed as
    /// every handle type already, so one would add no way of passing them,
    /// only a call to settle again for each (`push` of what each of two
    /// calls returned).
    pub(super) fn known_kinds(&self, args: &[Expr], sources: bool) -> Result<Vec<(usize, String)>, String> {
        let mut known = Vec::new();
        for (at, arg) in args.iter().enumerate() {
            if let Some(kind) = self.known_kind(arg).filter(|kind| sources || !matches!(kind, Known::Returned(_))) {
                known.push((at + 1, self.known_text(kind)));
            } else if !sources {
                continue;
            } else if let Some(symbol) = self.value_source(arg)? {
                known.push((at + 1, format!("{RETURNED_KIND}{symbol}")));
            }
        }
        Ok(known)
    }

    /// The adapter of the Rust call whose value `expr` is, once compiled:
    /// the call itself, a local bound to it, or it dereferenced (an async
    /// call's value). None for anything else.
    pub(super) fn value_source(&self, expr: &Expr) -> Result<Option<String>, String> {
        Ok(match expr {
            Expr::Symbol(name) => match self.variables.get(name).and_then(|local| local.known) {
                Some(Known::Returned(at)) => Some(self.returned_calls[at].clone()),
                _ => None,
            },
            Expr::Deref { expr } => self.value_source(expr)?,
            _ => match self.returned_in(expr, &mut Vec::new())? {
                Some(Returned::Call(symbol)) => Some(symbol),
                _ => None,
            },
        })
    }

    /// `Known::Returned` of the Rust call `symbol`.
    pub(super) fn returned_known(&mut self, symbol: String) -> Known {
        let at = match self.returned_calls.iter().position(|s| *s == symbol) {
            Some(at) => at,
            None => {
                self.returned_calls.push(symbol);
                self.returned_calls.len() - 1
            }
        };
        Known::Returned(at)
    }
}

/// `base`, a call of `args`, with all the compiler knows of them: what its
/// closures return, the Rust types its arguments are hinted, and the kinds
/// of value they are known to be. The one way a call is made, so a call is
/// the same call wherever it is named.
fn finished(base: RustCall, args: &[Expr], returns: Vec<ClosureReturn>, known: Vec<(usize, String)>) -> RustCall {
    base.returning(returns).hinting(args).knowing(known).untold_of(args)
}

/// A Rust call's node, by its arguments as written (`args`, borrowed from
/// the call's form): the address they are at, the same where the call is
/// compiled and where a closure returning its value is read, as both read
/// the one form. A call of no arguments has none.
fn call_node(args: &[Expr]) -> Option<usize> {
    (!args.is_empty()).then_some(args.as_ptr() as usize)
}

/// What follows a method's name for a call of its own (see
/// `RustCall::returning`): the runtime finds `new#…` on a Rust value, and
/// `new` on any other.
pub const RETURNING_MARK: char = '#';

impl RustCall {
    /// The call with closures returning as `returns` says: its own adapter
    /// and, for a method, its own name in the runtime (`new#…`).
    pub fn returning(mut self, returns: Vec<ClosureReturn>) -> Self {
        if returns.is_empty() {
            return self;
        }
        let shape: Vec<String> = returns.iter().map(ClosureReturn::key).collect();
        let id = fnv1a(&format!("{} returning {}", self.symbol, shape.join(", "))) as u32;
        self.symbol = format!("{}_r{id:08x}", self.symbol);
        if let Some(name) = &self.method {
            self.method = Some(format!("{name}{RETURNING_MARK}{id:08x}"));
        }
        self.returns = returns;
        self
    }

    /// The method call with the generic arguments the program gives
    /// (`(.to-vec2 t :types [f64])`, Rust's `t.to_vec2::<f64>()`): its own
    /// adapter and its own name in the runtime, as for `returning`.
    pub fn typed(mut self, types: Vec<String>) -> Self {
        if types.is_empty() {
            return self;
        }
        let id = fnv1a(&format!("{} typed {}", self.symbol, types.join(", "))) as u32;
        self.symbol = format!("{}_t{id:08x}", self.symbol);
        if let Some(name) = &self.method {
            self.method = Some(format!("{name}{RETURNING_MARK}{id:08x}"));
        }
        self.types = types;
        self
    }

    /// The method as a call writes it: its name, and the generic arguments
    /// the program gives (`to_vec2::<f64>`).
    pub fn method_path(&self) -> String {
        if self.types.is_empty() {
            self.path.clone()
        } else {
            format!("{}::<{}>", self.path, self.types.join(", "))
        }
    }

    /// The call with the Rust types `args` are hinted (see `hinted`): its
    /// own adapter and, for a method, its own name in the runtime, as for
    /// `returning`.
    pub fn hinting(mut self, args: &[Expr]) -> Self {
        let hinted: Vec<(usize, String)> = args
            .iter()
            .enumerate()
            .filter_map(|(at, arg)| match arg {
                Expr::Hinted { tag, .. } if clorus_syntax::ast::rust_type_hint(tag) => Some((at + 1, tag.clone())),
                _ => None,
            })
            .collect();
        if hinted.is_empty() {
            return self;
        }
        let shape: Vec<String> = hinted.iter().map(|(at, ty)| format!("{at}:{ty}")).collect();
        let id = fnv1a(&format!("{} hinting {}", self.symbol, shape.join(", "))) as u32;
        self.symbol = format!("{}_h{id:08x}", self.symbol);
        if let Some(name) = &self.method {
            self.method = Some(format!("{name}{RETURNING_MARK}h{id:08x}"));
        }
        self.hinted = hinted;
        self
    }

    /// The call with the kinds of value its arguments are known to be (see
    /// `known`, and `CodeGen::known_kinds`): its own adapter and, for a
    /// method, its own name in the runtime, as for `hinting`.
    pub fn knowing(mut self, known: Vec<(usize, String)>) -> Self {
        if known.is_empty() {
            return self;
        }
        let shape: Vec<String> = known.iter().map(|(at, kind)| format!("{at}:{kind}")).collect();
        let id = fnv1a(&format!("{} knowing {}", self.symbol, shape.join(", "))) as u32;
        self.symbol = format!("{}_k{id:08x}", self.symbol);
        if let Some(name) = &self.method {
            self.method = Some(format!("{name}{RETURNING_MARK}k{id:08x}"));
        }
        self.known = known;
        self
    }

    /// The call given `args`: which are functions whose code does not say
    /// what they return (see `untold`).
    pub fn untold_of(mut self, args: &[Expr]) -> Self {
        let told: HashSet<usize> = self.returns.iter().map(|r| r.arg).collect();
        self.untold = (1..=args.len()).filter(|at| matches!(args[at - 1], Expr::Fn { .. }) && !told.contains(at)).collect();
        self
    }

    /// For a method call, the name the program calls it by (without what
    /// a call of its own adds).
    pub fn method_name(&self) -> Option<&str> {
        self.method.as_deref().map(|m| m.split(RETURNING_MARK).next().unwrap_or(m))
    }

    /// A call of the function at `path` with `arity` arguments.
    pub fn function(path: &str, arity: usize) -> Self {
        Self::generic(path, arity, &[])
    }

    /// A call of the function at `path` with `arity` arguments and the
    /// generic arguments `types`.
    pub fn generic(path: &str, arity: usize, types: &[String]) -> Self {
        let name = if types.is_empty() { format!("fn {path}/{arity}") } else { format!("fn {path}<{}>/{arity}", types.join(", ")) };
        let symbol = format!("clorus_rs_{:016x}", fnv1a(&name));
        RustCall {
            symbol,
            path: path.to_string(),
            arity,
            method: None,
            types: types.to_vec(),
            untold: Vec::new(),
            hinted: Vec::new(),
            known: Vec::new(),
            generics_on_function: false,
            in_call: false,
            tuple: false,
            via: None,
            source: None,
            reified: Vec::new(),
            hints: Vec::new(),
            value: false,
            returns: Vec::new(),
            sites: 0,
            chained: None,
        }
    }

    /// A call of `name`, a function the program writes in Rust: `item`
    /// defines it, and the bridge holds it in a module named by the item,
    /// so a changed item is a new function (and a new adapter).
    pub fn inline(name: &str, item: &str, arity: usize) -> Self {
        let module = format!("{INLINE_MODULE}{:016x}", fnv1a(item));
        let mut call = Self::function(&format!("{module}::{}", rust_name(name)), arity);
        call.source = Some(item.to_string());
        call
    }

    /// The Rust the bridge holds for a function the program writes in
    /// Rust: its item, in its module.
    pub fn inline_module(&self) -> Option<String> {
        let item = self.source.as_ref()?;
        let module = self.path.split("::").next()?;
        Some(format!("pub mod {module} {{\n{item}\n}}\n"))
    }

    /// For a function the program writes in Rust, its name.
    pub fn inline_name(&self) -> Option<&str> {
        self.source.as_ref()?;
        self.path.rsplit("::").next()
    }

    /// Whether the path names a function of a type (`HashMap::new`), whose
    /// generic arguments are the type's by Rust's convention.
    pub fn of_a_type(&self) -> bool {
        let mut segments = self.path.rsplit("::");
        segments.next();
        segments.next().is_some_and(|ty| ty.starts_with(char::is_uppercase))
    }

    /// The path an adapter calls: with the generic arguments on the type
    /// (`HashMap::<String, i64>::new`) or on the function
    /// (`std::mem::size_of::<u64>`).
    pub fn target(&self) -> String {
        if let (Some(via), Some((ty, function))) = (&self.via, self.path.rsplit_once("::")) {
            if self.of_a_type() {
                // In `<Ty as Trait>::f`, a type's generic arguments follow
                // it without `::`.
                let generics = self.types.join(", ");
                return match (self.types.is_empty(), self.generics_on_function) {
                    (true, _) => format!("<{ty} as {via}>::{function}"),
                    (false, false) => format!("<{ty}<{generics}> as {via}>::{function}"),
                    (false, true) => format!("<{ty} as {via}>::{function}::<{generics}>"),
                };
            }
        }
        if self.types.is_empty() {
            return self.path.clone();
        }
        let generics = format!("::<{}>", self.types.join(", "));
        match self.path.rsplit_once("::") {
            Some((ty, function)) if self.of_a_type() && !self.generics_on_function => format!("{ty}{generics}::{function}"),
            _ => format!("{}{generics}", self.path),
        }
    }

    /// A call of the method the program calls `name`, with `arity`
    /// arguments besides the value it is called on.
    pub fn method(name: &str, arity: usize) -> Self {
        let symbol = format!("clorus_rm_{:016x}", fnv1a(&format!("method {name}/{arity}")));
        RustCall {
            symbol,
            path: rust_name(name),
            arity,
            method: Some(name.to_string()),
            types: Vec::new(),
            untold: Vec::new(),
            hinted: Vec::new(),
            known: Vec::new(),
            generics_on_function: false,
            in_call: false,
            tuple: false,
            via: None,
            source: None,
            reified: Vec::new(),
            hints: Vec::new(),
            value: false,
            returns: Vec::new(),
            sites: 0,
            chained: None,
        }
    }

    /// The chain of `outer` called on the value of `inner`, two method
    /// calls (see `chained`): one call of both one's arguments, the inner
    /// one's first, by a name of its own the runtime finds it by.
    pub fn chain(inner: &RustCall, outer: &RustCall) -> Self {
        let id = fnv1a(&format!("chain {} {}", inner.symbol, outer.symbol));
        let name = |call: &RustCall| call.method_name().unwrap_or(&call.path).to_string();
        let mut call = Self::method(outer.method_name().unwrap_or(&outer.path), inner.arity + outer.arity);
        call.symbol = format!("clorus_rm_{id:016x}");
        call.path = outer.path.clone();
        call.method = Some(format!("{}{RETURNING_MARK}c{:08x}", outer.method_name().unwrap_or(&outer.path), id as u32));
        call.known = inner.known.iter().cloned().chain(outer.known.iter().map(|(at, kind)| (at + inner.arity, kind.clone()))).collect();
        let own = inner.chained.as_ref().map_or(inner.arity, |deeper| inner.arity - deeper.arity_in_all());
        call.chained = Some(Chained { symbol: inner.symbol.clone(), path: inner.path.clone(), name: name(inner), arity: own, inner: inner.chained.clone().map(Box::new) });
        call
    }

    /// The method called on `receiver` with `args`, as Rust code: for a
    /// chain (see `chained`), the inner call's `Result` and `Option`
    /// unwrapped before the outer one is called on its value, the whole a
    /// `Result` (see `clorus_interop::chained!`), in code returning one.
    pub fn applied_on(&self, receiver: &str, args: &[String], generics: bool) -> String {
        let path = if generics { self.method_path() } else { self.path.clone() };
        match &self.chained {
            Some(inner) => {
                let (first, rest) = args.split_at(inner.arity_in_all().min(args.len()));
                format!(
                    "clorus_interop::chained!({}, {:?}, |value| value.{path}({}))",
                    inner.applied_on(receiver, first),
                    self.method_name().unwrap_or(&self.path),
                    rest.join(", ")
                )
            }
            None => self.applied(&format!("{receiver}.{path}"), &args.join(", ")),
        }
    }

    /// Whether this is a chain of two method calls (see `chained`).
    pub fn is_chain(&self) -> bool {
        self.chained.is_some()
    }

    /// A `reify` of the Rust trait at `path` defining `methods` (each one's
    /// name and arity besides the value): what the bridge implements the
    /// trait with, for values of that `reify`. Two of the same trait
    /// defining the same methods are one.
    pub fn reified(path: &str, methods: &[(String, usize)], hints: &[(String, String)]) -> Self {
        let mut methods = methods.to_vec();
        methods.sort();
        let mut hints = hints.to_vec();
        hints.sort();
        let named: Vec<String> = methods
            .iter()
            .map(|(name, arity)| match hints.iter().find(|(hinted, _)| hinted == name) {
                Some((_, hint)) => format!("{name}/{arity}^{hint}"),
                None => format!("{name}/{arity}"),
            })
            .collect();
        let symbol = format!("clorus_rt_{:016x}", fnv1a(&format!("reify {path} {}", named.join(" "))));
        RustCall {
            symbol,
            path: path.to_string(),
            arity: 0,
            method: None,
            types: Vec::new(),
            untold: Vec::new(),
            hinted: Vec::new(),
            known: Vec::new(),
            generics_on_function: false,
            in_call: false,
            tuple: false,
            via: None,
            source: None,
            reified: methods,
            hints,
            value: false,
            returns: Vec::new(),
            sites: 0,
            chained: None,
        }
    }

    /// The function at `path` as a value: what the bridge makes a Clorus
    /// function of, once `rustc` says how many arguments it takes.
    pub fn value(path: &str) -> Self {
        let mut call = Self::function(path, 0);
        call.symbol = format!("clorus_rv_{:016x}", fnv1a(&format!("value {path}")));
        call.value = true;
        call
    }

    /// Whether this is a `reify` of a Rust trait rather than a call.
    pub fn is_reified(&self) -> bool {
        !self.reified.is_empty()
    }

    /// Each of Clojure's functions on Rust values (`+`, `count`, `seq`),
    /// as a method the bridge settles on every type the program's values
    /// can have (see `clorus_interop::clojure`).
    pub fn clojure_functions() -> Vec<RustCall> {
        clorus_interop::clojure::FUNCTIONS
            .iter()
            .map(|(name, arity, rust)| RustCall {
                symbol: format!("clorus_rc_{:016x}", fnv1a(&format!("clojure {name}/{arity}"))),
                path: rust.to_string(),
                arity: *arity,
                method: Some(name.to_string()),
                types: Vec::new(),
                untold: Vec::new(),
                hinted: Vec::new(),
                known: Vec::new(),
                generics_on_function: false,
                in_call: false,
            tuple: false,
            via: None,
                source: None,
                reified: Vec::new(),
            hints: Vec::new(),
                value: false,
                returns: Vec::new(),
                sites: 0,
                chained: None,
            })
            .collect()
    }

    /// Whether this is one of Clojure's functions rather than a method the
    /// program calls: it never takes the value it is called on, and a type
    /// it cannot be called on simply has no such function.
    pub fn is_clojure_function(&self) -> bool {
        self.symbol.starts_with("clorus_rc_")
    }

    pub fn is_method(&self) -> bool {
        self.method.is_some()
    }

    /// A read of the public field `name` of a Rust value (`(.-key event)`
    /// is `&event.key`): a method of no arguments, which the runtime finds
    /// as `-key`, so a field and a method of one name stay apart.
    pub fn field(name: &str) -> Self {
        let mut call = Self::method(&format!("{FIELD_MARK}{name}"), 0);
        call.path = rust_name(name);
        call
    }

    /// Whether the call reads a field (see `field`).
    pub fn is_field(&self) -> bool {
        self.method_name().is_some_and(|m| m.starts_with(FIELD_MARK))
    }

    /// The call of `target`, a method as a call writes it (`value.name`),
    /// with `args`; a field's, a reference to the field.
    pub fn applied(&self, target: &str, args: &str) -> String {
        if self.is_field() {
            format!("(&{target})")
        } else {
            format!("{target}({args})")
        }
    }
}

/// What a field's name starts with as the runtime finds it (see
/// `RustCall::field`), as `(.-key x)` writes it.
pub const FIELD_MARK: char = '-';

/// The prefix of the module the bridge holds a function written in Rust
/// in (see `RustCall::inline`).
const INLINE_MODULE: &str = "clorus_inline_";

/// FNV-1a, 64 bits: a stable name for an adapter, the same in every build.
fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Why a call into Rust cannot be made.
#[derive(Debug, Clone, PartialEq)]
pub struct RustCallError {
    /// The adapter of the call, when the error is one call's.
    pub symbol: Option<String>,
    pub message: String,
}

impl From<String> for RustCallError {
    fn from(message: String) -> Self {
        RustCallError { symbol: None, message }
    }
}

/// Builds the adapters a program calls into the bridge and loads it, so
/// their symbols resolve: given the adapters not given before.
pub type RustBridgeHook<'ctx> = Box<dyn FnMut(&[RustCall]) -> Result<(), Vec<RustCallError>> + 'ctx>;

/// A type's name without its namespace (`Hello` of `my.app.Hello` or
/// `my.app/Hello`): how a closure's last form constructs it.
fn simple_type_name(name: &str) -> &str {
    name.rsplit(['/', '.']).next().unwrap_or(name)
}

/// A Rust name from a Clorus one: Rust names cannot hold a `-`, so a
/// Clojure-style `new-v4` is `new_v4`.
pub(super) fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

/// The alias an import, as written, goes by: `uuid::Uuid` is `Uuid` unless
/// `:as` says otherwise, as Rust's `use uuid::Uuid` binds it; a crate is
/// called by its name as the import writes it (`serde-json/to-string`).
pub(super) fn rust_import_alias(path: &str, alias: Option<&str>) -> String {
    alias.map(str::to_string).unwrap_or_else(|| path.rsplit("::").next().unwrap_or(path).to_string())
}

impl<'ctx> CodeGen<'ctx> {
    /// Install the hook that builds adapters into the bridge.
    pub fn set_rust_bridge(&mut self, hook: RustBridgeHook<'ctx>) {
        self.rust_bridge = Some(hook);
    }

    /// Build the adapters called since the last time into the bridge,
    /// through the hook: before the code calling them runs.
    pub fn prepare_rust_calls(&mut self) -> Result<(), String> {
        if self.rust_calls_new.is_empty() {
            return Ok(());
        }
        let calls = std::mem::take(&mut self.rust_calls_new);
        let Some(hook) = self.rust_bridge.as_mut() else {
            return Err(format!("{} calls Rust, which needs the Rust bridge a project run has", calls[0].path));
        };
        let result = hook(&calls);
        result.map_err(|errors| {
            // Each one where the program makes the call: the first marked
            // there, the others saying where. (The bridge is built when the
            // code runs, maybe after another form, or file, is compiled.)
            let mut messages = Vec::new();
            for error in errors {
                match error.symbol.as_ref().and_then(|symbol| self.rust_call_sites.get(symbol)).cloned() {
                    Some((file, pos)) if messages.is_empty() => {
                        self.error_place = Some(ErrorPlace { pos, subject: None, file: Some(file) });
                        messages.push(error.message);
                    }
                    Some((file, pos)) => messages.push(format!("{file}:{}:{}: {}", pos.line, pos.column, error.message)),
                    None => messages.push(error.message),
                }
            }
            messages.join("\n")
        })
    }

    /// Whether `symbol` names an adapter into Rust the program calls: one
    /// the bridge defines, which compiled code only declares.
    pub fn is_rust_adapter(&self, symbol: &str) -> bool {
        self.rust_calls.contains_key(symbol)
    }

    /// Every adapter the program calls, for a build ahead of time to link.
    pub fn rust_calls(&self) -> Vec<RustCall> {
        self.rust_calls.values().cloned().collect()
    }

    /// Whether the program calls a Rust function: then it links a bridge
    /// (a method is only ever called on a value one returned).
    pub fn calls_rust(&self) -> bool {
        self.rust_calls.values().any(|call| !call.is_method() && !call.is_reified())
    }

    /// `(__clorus_rust_reified "geo::Shape" [["area" 0] ...] instance)`, a
    /// `reify` of a Rust trait: the instance, recorded for the bridge to
    /// implement the trait for (see `RustCall::reified`).
    pub(super) fn compile_rust_reified(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        // A type's (`deftype`, `defrecord`, `extend-type`) names the type.
        let (path, methods, instance, type_name) = match args {
            [Expr::String(path), Expr::Vector(methods), instance] => (path, methods, instance, None),
            [Expr::String(path), Expr::Vector(methods), instance, Expr::String(type_name)] => (path, methods, instance, Some(type_name)),
            _ => return Err(format!("{} takes a trait's path, its methods and an instance", clorus_syntax::protocols::RUST_REIFIED)),
        };
        let mut hints = Vec::new();
        let methods = methods
            .iter()
            .map(|method| match method {
                Expr::Vector(parts) => match parts.as_slice() {
                    [Expr::String(name), Expr::Long(arity)] => Ok((name.clone(), *arity as usize)),
                    [Expr::String(name), Expr::Long(arity), Expr::String(hint)] => {
                        hints.push((name.clone(), hint.clone()));
                        Ok((name.clone(), *arity as usize))
                    }
                    _ => Err(format!("{path}: a reified method is its name, arity and hint")),
                },
                _ => Err(format!("{path}: a reified method is its name, arity and hint")),
            })
            .collect::<Result<Vec<_>, String>>()?;
        // Only with a bridge to build it, as a method is recorded.
        if self.rust_bridge.is_some() {
            let call = RustCall::reified(path, &methods, &hints);
            if let Some(type_name) = type_name {
                let symbols = self.rust_trait_types.entry(simple_type_name(type_name).to_string()).or_default();
                if !symbols.contains(&call.symbol) {
                    symbols.push(call.symbol.clone());
                }
            }
            let pos = self.call_position();
            self.record_rust_call(&call, pos, None);
        }
        self.compile_expr(instance)
    }

    /// A call's arguments, and its generic arguments: `:types [T ...]` as
    /// its last two forms. A type is a symbol (`String`, `i64`, an imported
    /// Rust type's alias) or a string in Rust's own spelling (`"Vec<u8>"`).
    fn rust_generic_arguments<'e>(&self, path: &str, args: &'e [Expr]) -> Result<(&'e [Expr], Vec<String>), String> {
        let [rest @ .., Expr::Keyword(option), Expr::Vector(types)] = args else { return Ok((args, Vec::new())) };
        if option.trim_start_matches(':') != "types" {
            return Ok((args, Vec::new()));
        }
        let types = types
            .iter()
            .map(|ty| match ty {
                Expr::Symbol(name) => Ok(match self.namespace.aliases.get(name).and_then(|t| t.strip_prefix(RUST_PATH_PREFIX)) {
                    Some(imported) => imported.to_string(),
                    None => name.clone(),
                }),
                Expr::String(spelled) => Ok(spelled.clone()),
                other => Err(format!(
                    "{path}: :types holds Rust types, as symbols (String, i64) or strings (\"Vec<u8>\"), not {other:?}"
                )),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((rest, types))
    }

    /// `(.name target args…)`, a call of `__clorus_method_call` with its
    /// name and arguments as written, recorded for the bridge to register
    /// on the Rust types that have the method: compiled here, with a bridge
    /// to build it (`None` without one). Its arguments are compiled first,
    /// so what its closures return is what their code compiled to (see
    /// `closure_returns`); then its name, a constant, which is the call's
    /// own (see `RustCall::returning`) when its closures make it one.
    /// `(.-name target)` of a value not known to be a record or type:
    /// recorded for the bridge as a field of the Rust types that have it,
    /// which the runtime reads when the value is one (see `RustCall::field`).
    pub(super) fn record_rust_field(&mut self, args: &[Expr]) {
        if self.rust_bridge.is_none() {
            return;
        }
        let [target, Expr::Keyword(name)] = args else { return };
        let name = name.trim_start_matches(':');
        // A record's or type's field, the value hinted or bound to one.
        if self.record_of(target, &super::primitives::Scope::new()).is_some_and(|id| self.record_types[id].fields.iter().any(|f| f == name)) {
            return;
        }
        let pos = self.call_position();
        self.record_rust_call(&RustCall::field(name), pos, None);
    }

    pub(super) fn compile_rust_method_call(&mut self, args: &[Expr]) -> Option<Result<PointerValue<'ctx>, String>> {
        self.rust_bridge.as_ref()?;
        let [target, Expr::String(name), list @ Expr::Vector(arguments)] = args else { return None };
        Some(self.compile_recorded_method_call(call_node(args), target, name, list, arguments))
    }

    fn compile_recorded_method_call(
        &mut self,
        node: Option<usize>,
        target: &Expr,
        name: &str,
        list: &Expr,
        arguments: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        let links = self.chain_links(target, name, arguments)?;
        if !links.is_empty() {
            return self.compile_method_chain(node, links, name, list);
        }
        let (runtime_name, _) = Self::runtime_primitive("__clorus_method_call").ok_or("__clorus_method_call is no runtime primitive")?;
        let function = self.module.get_function(runtime_name).ok_or_else(|| format!("{runtime_name} not declared"))?;
        let pos = self.call_position();
        let mark = self.temporaries.len();
        let target = self.compile_argument(target)?;
        // Its generic arguments, `:types [...]` last, as a function's.
        let (arguments, types) = self.rust_generic_arguments(name, arguments)?;
        let list = if types.is_empty() { self.compile_argument(list)? } else { self.compile_argument(&Expr::Vector(arguments.to_vec()))? };
        let known = self.known_kinds(arguments, false)?;
        let call = finished(RustCall::method(name, arguments.len()).typed(types), arguments, self.closure_returns(arguments)?, known);
        self.record_rust_call(&call, pos, node);
        let own = call.method.clone().unwrap_or_else(|| name.to_string());
        let name = self.compile_argument(&Expr::String(own))?;
        let result = self
            .builder
            .build_call(function, &[target.into(), name.into(), list.into()], &format!("{runtime_name}_call"))
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime_name} returns no value"))?
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// For `(.name target arguments...)` whose `target` is a method call
    /// itself: the chain's links (see `RustCall::chained`), innermost
    /// first, each its form's arguments (`[target, name, [args]]`), the
    /// first's target the chain's. No link has generic arguments, hints,
    /// closures or a field; and every link's arguments but the first's
    /// are literals or locals, so evaluating them all before the first
    /// call, as the chain does, is as evaluating each before its own.
    fn chain_links<'e>(&self, target: &'e Expr, name: &str, arguments: &[Expr]) -> Result<Vec<&'e [Expr]>, String> {
        let plain = |name: &str, args: &[Expr]| -> Result<bool, String> {
            let (_, types) = self.rust_generic_arguments(name, args)?;
            Ok(types.is_empty()
                && !name.starts_with(FIELD_MARK)
                && args.iter().all(|arg| !matches!(arg, Expr::Fn { .. }) && !matches!(arg, Expr::Hinted { tag, .. } if clorus_syntax::ast::rust_type_hint(tag))))
        };
        let settled = |args: &[Expr]| {
            args.iter().all(|arg| {
                matches!(arg, Expr::Long(_) | Expr::Double(_) | Expr::String(_) | Expr::Bool(_) | Expr::Nil | Expr::Keyword(_))
                    || matches!(arg, Expr::Symbol(s) if self.variables.contains_key(s))
            })
        };
        if !settled(arguments) || !plain(name, arguments)? {
            return Ok(Vec::new());
        }
        let mut links = Vec::new();
        let mut at = target;
        while let Expr::Call { func, args: link, .. } = at {
            let [inner, Expr::String(inner_name), Expr::Vector(inner_arguments)] = link.as_slice() else { break };
            if func != "__clorus_method_call" || !plain(inner_name, inner_arguments)? {
                break;
            }
            links.push(link.as_slice());
            if !settled(inner_arguments) {
                break;
            }
            at = inner;
        }
        links.reverse();
        Ok(links)
    }

    /// `(.name ...)` on the value of a chain of method calls (`links`, see
    /// `chain_links`): each call recorded, and the chains of its first
    /// links. The target and every link's arguments are evaluated once, in
    /// order; then, where a bridge registered a chain (see the runtime's
    /// `clorus_method_chains`), the runtime's `clorus_method_chain` calls
    /// the longest the target has and the links after it in turn; else the
    /// links are called in turn here, as nested calls are.
    fn compile_method_chain(&mut self, node: Option<usize>, links: Vec<&[Expr]>, name: &str, list: &Expr) -> Result<PointerValue<'ctx>, String> {
        let method_call = {
            let (runtime_name, _) = Self::runtime_primitive("__clorus_method_call").ok_or("__clorus_method_call is no runtime primitive")?;
            self.module.get_function(runtime_name).ok_or_else(|| format!("{runtime_name} not declared"))?
        };
        let declared = |name: &str| self.module.get_function(name).ok_or_else(|| format!("{name} not declared"));
        let (chains_registered, method_chain) = (declared("clorus_method_chains")?, declared("clorus_method_chain")?);
        let pos = self.call_position();
        let mark = self.temporaries.len();
        let target = self.compile_argument(&links[0][0])?;
        // The outer call, a link like the others (its target unread).
        let outer = [Expr::Nil, Expr::String(name.to_string()), list.clone()];
        let mut names = Vec::new();
        let mut lists = Vec::new();
        let mut chains = Vec::new();
        let mut chain: Option<RustCall> = None;
        for (at, link) in links.iter().copied().chain(std::iter::once(&outer[..])).enumerate() {
            let [_, Expr::String(link_name), link_list @ Expr::Vector(link_arguments)] = link else {
                return Err("internal compiler error: a link of a method chain is no method call".to_string());
            };
            lists.push(self.compile_argument(link_list)?);
            let known = self.known_kinds(link_arguments, false)?;
            let call = finished(RustCall::method(link_name, link_arguments.len()), link_arguments, Vec::new(), known);
            let link_node = if at == links.len() { node } else { call_node(link) };
            self.record_rust_call(&call, pos, link_node);
            names.push(call.method.clone().unwrap_or_else(|| link_name.clone()));
            chain = Some(match chain {
                None => call,
                Some(inner) => {
                    let fused = RustCall::chain(&inner, &call);
                    self.record_rust_call(&fused, pos, None);
                    chains.push(fused.method.clone().unwrap_or_default());
                    fused
                }
            });
        }
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("a method chain outside a function")?;
        let (fused_block, links_block, done) = (
            self.context.append_basic_block(function, "chain_fused"),
            self.context.append_basic_block(function, "chain_links"),
            self.context.append_basic_block(function, "chain_done"),
        );
        let registered = self.builder.build_call(chains_registered, &[], "chains").unwrap().try_as_basic_value().left().ok_or("clorus_method_chains returns no value")?;
        let registered = self.builder.build_int_compare(IntPredicate::NE, registered.into_int_value(), self.context.i8_type().const_zero(), "chains_registered").unwrap();
        self.builder.build_conditional_branch(registered, fused_block, links_block).unwrap();
        let strings = |names: &[String]| Expr::Vector(names.iter().map(|n| Expr::String(n.clone())).collect());
        let value_of = |call: inkwell::values::CallSiteValue<'ctx>| call.try_as_basic_value().left().map(|v| v.into_pointer_value()).ok_or("a method call returns no value");

        // The runtime calls the longest chain the target has.
        self.builder.position_at_end(fused_block);
        let branch = self.temporaries.len();
        let (names_value, chains_value) = (self.compile_argument(&strings(&names))?, self.compile_argument(&strings(&chains))?);
        let ptr = self.context.ptr_type(AddressSpace::default());
        // In the entry block, so a chain in a loop takes no more stack.
        let array_type = ptr.array_type(lists.len() as u32);
        let array = self.entry_alloca(array_type, "chain_lists");
        for (i, list) in lists.iter().enumerate() {
            let slot = unsafe { self.builder.build_gep(ptr, array, &[self.context.i64_type().const_int(i as u64, false)], "chain_list") }.unwrap();
            self.builder.build_store(slot, *list).unwrap();
        }
        let count = self.context.i64_type().const_int(lists.len() as u64, false);
        let fused = value_of(self.builder.build_call(method_chain, &[target.into(), names_value.into(), chains_value.into(), array.into(), count.into()], "chain").unwrap())?;
        self.release_arguments(branch)?;
        let fused_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(done).unwrap();

        // No chain registered: the links in turn, each value raised when it
        // is an exception, as nested calls' are.
        self.builder.position_at_end(links_block);
        let branch = self.temporaries.len();
        let mut value = target;
        for (at, (link_name, list)) in names.iter().zip(&lists).enumerate() {
            let own = self.compile_argument(&Expr::String(link_name.clone()))?;
            value = value_of(self.builder.build_call(method_call, &[value.into(), own.into(), (*list).into()], "chain_link").unwrap())?;
            if at + 1 < names.len() {
                self.raise_if_exception(value);
                self.temporaries.push(value);
            }
        }
        self.release_arguments(branch)?;
        let links_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(done).unwrap();

        self.builder.position_at_end(done);
        let result = self.builder.build_phi(ptr, "chain_value").unwrap();
        result.add_incoming(&[(&fused, fused_end), (&value, links_end)]);
        let result = result.as_basic_value().into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// What the closure literals among `args` return, where their code says
    /// (see `ClosureReturn`). Read once `args` are compiled: a closure
    /// returning a Rust call's value returns that call as it compiled.
    fn closure_returns(&self, args: &[Expr]) -> Result<Vec<ClosureReturn>, String> {
        let mut returns = Vec::new();
        for (at, arg) in args.iter().enumerate() {
            let Expr::Fn { params, rest_param: None, body, hints } = arg else { continue };
            let returned = match hints.ret.as_deref() {
                Some(hint) => self.hinted_return(hint),
                None => self.returned_by(body)?,
            };
            if let Some(returned) = returned {
                returns.push(ClosureReturn { arg: at + 1, params: params.len(), returned });
            }
        }
        Ok(returns)
    }

    /// What a closure's hint says it returns: a value of a type of the
    /// program's that implements Rust traits, or of a Rust type.
    fn hinted_return(&self, hint: &str) -> Option<Returned> {
        if let Some(symbols) = self.rust_trait_types.get(simple_type_name(hint)) {
            return Some(Returned::Reified(symbols.clone()));
        }
        match self.namespace.aliases.get(hint).and_then(|t| t.strip_prefix(RUST_PATH_PREFIX)) {
            Some(path) => Some(Returned::Type(path.to_string())),
            None if hint.contains("::") || hint.contains('<') => Some(Returned::Type(hint.to_string())),
            None => None,
        }
    }

    /// What `expr` evaluates to, where its form says: a value constructed
    /// of a type implementing Rust traits, or the value of a Rust call.
    /// The last form of a `do` or `let` is what it evaluates to; a local
    /// is what its binding's value is; an `if` is what both its branches
    /// are, when they agree.
    fn returned_by(&self, expr: &Expr) -> Result<Option<Returned>, String> {
        self.returned_in(expr, &mut Vec::new())
    }

    /// [`Self::returned_by`] with the locals in scope, innermost last: each
    /// with what its value returns, `None` when its form does not say (a
    /// destructured name, or one bound to anything else), so it hides an
    /// outer binding of the same name.
    fn returned_in(&self, expr: &Expr, locals: &mut Vec<(String, Option<Returned>)>) -> Result<Option<Returned>, String> {
        Ok(match expr {
            Expr::Do { exprs } => match exprs.last() {
                Some(last) => self.returned_in(last, locals)?,
                None => None,
            },
            Expr::Let { bindings, body } => {
                let scope = locals.len();
                for (pattern, value) in bindings {
                    let returned = self.returned_in(value, locals)?;
                    match pattern {
                        Pattern::Symbol(name) => locals.push((name.clone(), returned)),
                        _ => locals.extend(clorus_syntax::destructure::pattern_names(pattern).into_iter().map(|n| (n, None))),
                    }
                }
                let returned = self.returned_in(body, locals);
                locals.truncate(scope);
                returned?
            }
            Expr::Symbol(name) => locals.iter().rev().find(|(local, _)| local == name).and_then(|(_, returned)| returned.clone()),
            Expr::If { then_branch, else_branch, .. } => {
                let then = self.returned_in(then_branch, locals)?;
                let otherwise = self.returned_in(else_branch, locals)?;
                then.filter(|then| otherwise.as_ref() == Some(then))
            }
            Expr::Call { func, args, .. } if func == "__clorus_method_call" => match args.as_slice() {
                [_, Expr::String(name), Expr::Vector(_)] if self.rust_bridge.is_some() => Some(self.compiled_call(args, || format!(".{name}"))?),
                _ => None,
            },
            Expr::Call { func, args, .. } => {
                // `(Hello. "x")`, which is `(->Hello "x")`.
                let constructed = func.rsplit('/').next().and_then(|f| f.strip_prefix("->"));
                if let Some(symbols) = constructed.and_then(|ty| self.rust_trait_types.get(ty)) {
                    return Ok(Some(Returned::Reified(symbols.clone())));
                }
                let Some((namespace, name)) = func.split_once('/') else { return Ok(None) };
                let Some(Ok(path)) = self.rust_call_path(namespace, name) else { return Ok(None) };
                if args.is_empty() {
                    // No arguments: nothing about the call depends on where
                    // it is, so it is the call compiled (and recorded by no
                    // node, as it has no arguments to be found by).
                    let (rest, types) = self.rust_generic_arguments(&path, args)?;
                    Some(Returned::Call(finished(RustCall::generic(&path, rest.len(), &types), rest, Vec::new(), Vec::new()).symbol))
                } else {
                    Some(self.compiled_call(args, || path.clone())?)
                }
            }
            _ => None,
        })
    }

    /// The Rust call of `args` (a call's arguments, as written), as it
    /// compiled: what a closure returning its value returns. Its closure is
    /// compiled before the call it is passed to is, so the call is there;
    /// were it not, the compiler would have lost track of it, which is
    /// said rather than taken for a closure returning nothing known.
    fn compiled_call(&self, args: &[Expr], what: impl FnOnce() -> String) -> Result<Returned, String> {
        match call_node(args).and_then(|node| self.rust_calls_by_node.get(&node)) {
            Some(symbol) => Ok(Returned::Call(symbol.clone())),
            None => Err(format!(
                "internal compiler error: the Rust call {} a closure returns was not compiled before the call the closure is passed to, \
                 so what the closure returns is not known; saying it, as (fn ^Type [...] ...), lets the call compile",
                what()
            )),
        }
    }

    /// Where a call about to be compiled is: at the code making it; else at
    /// its top-level form.
    fn call_position(&self) -> Pos {
        if self.position.is_known() {
            self.position
        } else {
            self.form_position
        }
    }

    /// Record `call`, made at `pos`, by the node of its arguments (see
    /// `call_node`) when it has one.
    fn record_rust_call(&mut self, call: &RustCall, pos: Pos, node: Option<usize>) {
        if let Some(node) = node {
            self.rust_calls_by_node.insert(node, call.symbol.clone());
        }
        match self.rust_calls.get_mut(&call.symbol) {
            // A method made in one more place: the bridge is told, as the
            // types it looks for methods on are bounded by how many (see
            // `RustCall::sites`).
            Some(known) if known.is_method() => {
                known.sites += 1;
                let told = known.clone();
                match self.rust_calls_new.iter_mut().find(|c| c.symbol == told.symbol) {
                    Some(waiting) => *waiting = told,
                    None => self.rust_calls_new.push(told),
                }
            }
            Some(_) => {}
            None => {
                let mut call = call.clone();
                if call.is_method() {
                    call.sites = 1;
                }
                self.rust_calls.insert(call.symbol.clone(), call.clone());
                self.rust_calls_new.push(call);
            }
        }
        if pos.is_known() && !self.source_file.is_empty() && !self.rust_call_sites.contains_key(&call.symbol) {
            self.rust_call_sites.insert(call.symbol.clone(), (self.source_file.clone(), pos));
        }
    }

    /// The Rust path `namespace/name` calls, when `namespace` is an alias
    /// of a Rust path or `rust` itself (`rust/std::env::var`); an error
    /// when the import's `:only` or `:rename` does not let it be called.
    pub(super) fn rust_call_path(&self, namespace: &str, name: &str) -> Option<Result<String, String>> {
        if namespace == "rust" && name.contains("::") {
            return Some(Ok(name.split("::").map(rust_name).collect::<Vec<_>>().join("::")));
        }
        let target = self.namespace.aliases.get(namespace)?;
        let path = target.strip_prefix(RUST_PATH_PREFIX)?;
        let name = match self.namespace.rust_selections.get(namespace) {
            Some(selection) => match selection.select(namespace, name) {
                Ok(name) => name,
                Err(e) => return Some(Err(e)),
            },
            None => rust_name(name),
        };
        Some(Ok(format!("{path}::{name}")))
    }

    /// `(path args...)`: a call of the Rust function at `path`, through its
    /// adapter.
    /// Its arguments are compiled first, so what its closures return is
    /// what their code compiled to (see `closure_returns`).
    pub(super) fn compile_rust_bridge_call(&mut self, path: &str, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let node = call_node(args);
        let (args, types) = self.rust_generic_arguments(path, args)?;
        let pos = self.call_position();
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
        let known = self.known_kinds(args, true)?;
        let call = finished(RustCall::generic(path, args.len(), &types), args, self.closure_returns(args)?, known);
        self.record_rust_call(&call, pos, node);
        self.call_adapter(&call, mark, &values)
    }

    /// `g/f` naming a Rust function, as a value: a Clorus function calling
    /// it, as Clojure's `str/join` is one.
    pub(super) fn compile_rust_value(&mut self, path: &str) -> Result<PointerValue<'ctx>, String> {
        self.compile_rust_adapter_call(RustCall::value(path), &[])
    }

    /// `(rust/inline* name item args...)`: a call of `name`, a function the
    /// program writes in Rust, defined by `item` (what `rust/defn` expands
    /// to), through its adapter.
    pub(super) fn compile_rust_inline_call(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let [Expr::String(name), Expr::String(item), args @ ..] = args else {
            return Err("rust/inline* takes a function's name and its Rust item, as strings, then its arguments".to_string());
        };
        let call = RustCall::inline(name, item, args.len());
        self.compile_rust_adapter_call(call, args)
    }

    fn compile_rust_adapter_call(&mut self, call: RustCall, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let pos = self.call_position();
        self.record_rust_call(&call, pos, None);
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
        self.call_adapter(&call, mark, &values)
    }

    /// Call `call`'s adapter with `values`, the arguments compiled since
    /// `mark`, released once it returns.
    fn call_adapter(&mut self, call: &RustCall, mark: usize, values: &[PointerValue<'ctx>]) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = match self.module.get_function(&call.symbol) {
            Some(function) => function,
            None => {
                let params: Vec<inkwell::types::BasicMetadataTypeEnum> = (0..call.arity).map(|_| ptr.into()).collect();
                self.module.add_function(&call.symbol, ptr.fn_type(&params, false), None)
            }
        };
        let path = call.target();
        let call_args: Vec<BasicMetadataValueEnum> = values.iter().map(|v| (*v).into()).collect();
        let result = self
            .builder
            .build_call(function, &call_args, "rust_call")
            .map_err(|e| format!("cannot call {path}: {e:?}"))?
            .try_as_basic_value()
            .left()
            .expect("an adapter returns a value")
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn an_adapters_name_is_its_call_in_every_build() {
        let a = RustCall::function("uuid::Uuid::new_v4", 0);
        assert_eq!(a, RustCall::function("uuid::Uuid::new_v4", 0));
        assert_ne!(a.symbol, RustCall::function("uuid::Uuid::new_v4", 1).symbol);
        assert_ne!(a.symbol, RustCall::function("uuid::Uuid::nil", 0).symbol);
        assert_eq!(a.symbol, "clorus_rs_".to_string() + &format!("{:016x}", fnv1a("fn uuid::Uuid::new_v4/0")));
    }

    fn compile(codegen: &mut CodeGen<'_>, source: &str) -> Result<(), String> {
        for (i, expr) in clorus_syntax::parse(source).unwrap().iter().enumerate() {
            codegen.wrap_in_function(expr, &format!("form_{i}"))?;
        }
        Ok(())
    }

    #[test]
    fn a_function_written_in_rust_lives_in_a_module_named_by_its_item() {
        let item = "pub fn mean(xs: Vec<f64>) -> f64 {\nxs.iter().sum::<f64>() / xs.len() as f64\n}";
        let call = RustCall::inline("mean", item, 1);
        let module = format!("{INLINE_MODULE}{:016x}", fnv1a(item));
        assert_eq!(call.path, format!("{module}::mean"));
        assert_eq!(call.inline_name(), Some("mean"));
        assert_eq!(call.inline_module(), Some(format!("pub mod {module} {{\n{item}\n}}\n")));
        // An edited item is another function, with another adapter.
        let edited = RustCall::inline("mean", &item.replace("sum", "product"), 1);
        assert_ne!(edited.symbol, call.symbol);
        // A Clojure name is Rust's: `-` is `_`.
        assert!(RustCall::inline("checked-div", "pub fn checked_div() {}", 0).path.ends_with("::checked_div"));
        assert_eq!(RustCall::function("geo::area", 1).inline_name(), None);
    }

    #[test]
    fn generic_arguments_go_on_the_type_or_the_function() {
        let types = ["String".to_string(), "i64".to_string()];
        let new = RustCall::generic("std::collections::HashMap::new", 0, &types);
        assert_eq!(new.target(), "std::collections::HashMap::<String, i64>::new");
        assert_ne!(new.symbol, RustCall::function("std::collections::HashMap::new", 0).symbol);
        let size = RustCall::generic("std::mem::size_of", 0, &["u64".to_string()]);
        assert_eq!(size.target(), "std::mem::size_of::<u64>");
        let mut convert = RustCall::generic("geo::Point::convert", 1, &["f64".to_string()]);
        assert_eq!(convert.target(), "geo::Point::<f64>::convert");
        convert.generics_on_function = true;
        assert_eq!(convert.target(), "geo::Point::convert::<f64>");
        assert_eq!(RustCall::function("geo::area", 1).target(), "geo::area");
    }

    #[test]
    fn types_are_given_after_the_arguments() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        compile(
            &mut codegen,
            "(ns app (:rust [std::collections::HashMap] [geo::Point]))
             (HashMap/new :types [String Point]) (HashMap/with-capacity 4 :types [\"Vec<u8>\" i64])",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let new = calls.iter().find(|c| c.path.ends_with("::new")).unwrap();
        assert_eq!((new.arity, new.types.clone()), (0, vec!["String".to_string(), "geo::Point".to_string()]));
        let sized = calls.iter().find(|c| c.path.ends_with("::with_capacity")).unwrap();
        assert_eq!((sized.arity, sized.types.clone()), (1, vec!["Vec<u8>".to_string(), "i64".to_string()]));
        let wrong = compile(&mut codegen, "(HashMap/new :types [:k])").unwrap_err();
        assert!(wrong.contains(":types holds Rust types"), "{wrong}");
    }

    #[test]
    fn a_method_call_is_recorded_only_with_a_bridge_to_build_it() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        // `(.to-string x)`, as the reader's expansion leaves it.
        compile(&mut codegen, "(defn f [x] (__clorus_method_call x \"to-string\" []))").unwrap();
        assert!(codegen.rust_calls().is_empty(), "no bridge: nothing recorded");

        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn f [x y] [(__clorus_method_call x \"to-string\" []) (__clorus_method_call x \"dist\" [y])
                            (__clorus_method_call y \"to-string\" [])])",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let methods: Vec<(&str, &str, usize)> =
            calls.iter().map(|c| (c.method.as_deref().unwrap(), c.path.as_str(), c.arity)).collect();
        assert_eq!(methods.len(), 2, "one per name and arity: {methods:?}");
        assert!(methods.contains(&("to-string", "to_string", 0)));
        assert!(methods.contains(&("dist", "dist", 1)));
        assert!(!codegen.calls_rust(), "methods alone link no bridge");
    }

    /// Nested method calls are a chain, each of its first links too, whose
    /// Rust code calls them in one expression: `(.as-str (.get (.captures
    /// re s) 1))`, regex's, where `captures` and `get` return values that
    /// borrow. An argument that is neither a literal nor a local (which
    /// the chain would evaluate before the inner call) ends it.
    #[test]
    fn nested_method_calls_are_a_chain_called_in_one_rust_expression() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn f [re s] [(__clorus_method_call (__clorus_method_call (__clorus_method_call re \"captures\" [s]) \"get\" [1]) \"as-str\" [])
                            (__clorus_method_call (__clorus_method_call re \"find\" [s]) \"start\" [(inc 1)])])",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let chains: Vec<&RustCall> = calls.iter().filter(|c| c.is_chain()).collect();
        assert_eq!(chains.len(), 2, "captures>get and captures>get>as-str, not find>start: {chains:?}");
        let whole = chains.iter().find(|c| c.method_name() == Some("as-str")).expect("the three links' chain");
        assert_eq!(whole.arity, 2, "the links' arguments, in all");
        assert!(whole.method.as_deref().unwrap().starts_with("as-str#c"), "{whole:?}");
        assert_eq!(
            whole.applied_on("r", &["s".to_string(), "i".to_string()], false),
            "clorus_interop::chained!(clorus_interop::chained!(r.captures(s), \"get\", |value| value.get(i))?, \"as-str\", |value| value.as_str())"
        );
        // Each link is a call of its own, as any method call is.
        for name in ["captures", "get", "as-str", "find", "start"] {
            assert!(calls.iter().any(|c| !c.is_chain() && c.method_name() == Some(name)), "{name}");
        }
    }

    /// A closure whose last form says what it returns makes its call one of
    /// its own: `(.new cx (fn [_] (.flex d)))` returns what `.flex` does.
    #[test]
    fn a_closure_saying_what_it_returns_makes_a_call_of_its_own() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn f [cx d] [(__clorus_method_call cx \"new\" [(fn [_] (let [x 1] (__clorus_method_call d \"flex\" [])))])
                             (__clorus_method_call cx \"new\" [(fn [_] 1)])
                             (__clorus_method_call cx \"new\" [(fn ^\"Vec<u8>\" [_] [])])])",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let flex = calls.iter().find(|c| c.method.as_deref() == Some("flex")).unwrap();
        let news: Vec<&RustCall> = calls.iter().filter(|c| c.method_name() == Some("new")).collect();
        assert_eq!(news.len(), 3, "{news:?}");
        let returned: Vec<Option<&Returned>> = news.iter().map(|c| c.returns.first().map(|r| &r.returned)).collect();
        assert!(returned.contains(&Some(&Returned::Call(flex.symbol.clone()))), "{returned:?}");
        assert!(returned.contains(&Some(&Returned::Type("Vec<u8>".to_string()))), "{returned:?}");
        // One whose value is not known says only that it is given a
        // function, which Rust takes only as a closure.
        let untold = news.iter().find(|c| c.returns.is_empty()).expect("the call whose closure says nothing");
        assert_eq!(untold.known, vec![(1, CALLABLE_KIND.to_string())]);
        assert!(news.iter().filter(|c| !c.returns.is_empty()).all(|c| c.method.as_deref().is_some_and(|m| m.starts_with("new#"))));
    }

    /// What a closure returns is the call its code compiled to, with all
    /// the compiler knows where it is (a literal's kind, a local's): the
    /// call is never derived again from its form, so the two cannot differ.
    /// So `(g/open (fn [] (Badge/new "ok")))` needs no hint.
    #[test]
    fn a_closure_returns_the_call_its_code_compiled_to() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        let badge = "(rust/geo::Badge::new \"ok\")";
        let closures = [
            format!("(fn [] {badge})"),                                    // a literal argument
            format!("(fn [] (let [b {badge}] b))"),                        // through a local
            format!("(fn [] (if c {badge} {badge}))"),                     // two branches that agree
            "(fn [] (let [s \"ok\"] (rust/geo::Badge::new s)))".to_string(),  // a local, shadowing s
            "(fn [] (__clorus_method_call d \"badge\" [\"ok\"]))".to_string(),   // a method
            "(fn [] (rust/geo::wrap 1 :types [i64]))".to_string(),         // explicit types
            "(fn [] (rust/geo::Badge::default))".to_string(),              // no arguments
        ];
        let opens: Vec<String> = closures.iter().map(|f| format!("(rust/geo::open {f})")).collect();
        compile(&mut codegen, &format!("(defn f [d c s] (let [s 1] [{}]))", opens.join(" "))).unwrap();
        let calls = codegen.rust_calls();
        let opens: Vec<&RustCall> = calls.iter().filter(|c| c.path == "geo::open").collect();
        assert!(!opens.is_empty());
        for open in &opens {
            let [ClosureReturn { returned: Returned::Call(symbol), .. }] = open.returns.as_slice() else {
                panic!("{open:?} returns one call's value")
            };
            assert!(calls.iter().any(|c| &c.symbol == symbol && c.path != "geo::open"), "{symbol} is a call compiled: {calls:?}");
        }
        // The literal and the inner `s` are strings, wherever the closure
        // is (the outer `s` is a long): one call, knowing so.
        let news: Vec<&RustCall> = calls.iter().filter(|c| c.path == "geo::Badge::new").collect();
        assert_eq!(news.len(), 1, "{news:?}");
        assert_eq!(news[0].known, vec![(1, "String".to_string())]);
        // One `open` for each call returned: the badge, the method, the
        // explicitly typed wrap and the default.
        assert_eq!(opens.len(), 4, "{opens:?}");
    }

    /// A closure returning a Rust call the compiler has no record of says
    /// so, where it is, rather than becoming a closure that returns nothing
    /// known (which `rustc` would report as a type it cannot infer).
    #[test]
    fn a_returned_call_with_no_record_is_an_internal_error() {
        let context = inkwell::context::Context::create();
        let codegen = CodeGen::new(&context, "test");
        let args = clorus_syntax::parse("[\"ok\"]").unwrap();
        let Expr::Vector(args) = &args[0] else { panic!() };
        let error = codegen.compiled_call(args, || "geo::Badge::new".to_string()).unwrap_err();
        assert!(error.contains("internal compiler error") && error.contains("geo::Badge::new") && error.contains("(fn ^Type"), "{error}");
    }

    /// What a local is bound to says what the closure returns, as the
    /// form itself would: through `let`, shadowing, and an `if` whose
    /// branches agree.
    #[test]
    fn a_closure_returning_a_local_returns_what_it_is_bound_to() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        let flex = "(__clorus_method_call d \"flex\" [])";
        let grow = "(__clorus_method_call d \"grow\" [])";
        let closures = [
            format!("(fn [_] (let [v {flex}] v))"),                          // flex
            format!("(fn [_] (let [v {flex} w v] w))"),                      // flex, through w
            format!("(fn [_] (let [v {grow}] (let [v {flex}] v)))"),         // flex: the inner v
            format!("(fn [_] (if c {flex} {flex}))"),                        // flex: both agree
            // unknown: an inner v bound to what says nothing hides it, as a
            // destructured v is once destructuring is lowered.
            format!("(fn [_] (let [v {flex}] (let [v (first [1])] v)))"),
            format!("(fn [_] (if c {flex} {grow}))"),                        // unknown: they disagree
            "(fn [_] (let [v 1] v))".to_string(),                            // unknown
        ];
        let calls: Vec<String> = closures.iter().map(|f| format!("(__clorus_method_call cx \"new\" [{f}])")).collect();
        compile(&mut codegen, &format!("(defn f [cx d c] [{}])", calls.join(" "))).unwrap();
        let calls = codegen.rust_calls();
        let symbol = |m: &str| calls.iter().find(|c| c.method.as_deref() == Some(m)).unwrap().symbol.clone();
        let (flex, grow) = (symbol("flex"), symbol("grow"));
        let news: Vec<&RustCall> = calls.iter().filter(|c| c.method_name() == Some("new")).collect();
        let returned: BTreeSet<Option<Returned>> = news.iter().map(|c| c.returns.first().map(|r| r.returned.clone())).collect();
        assert_eq!(returned, BTreeSet::from([Some(Returned::Call(flex)), None]), "{news:?}");
        assert!(!returned.contains(&Some(Returned::Call(grow))));
    }

    /// A call hinting an argument's Rust type is a call of its own: its
    /// adapter passes the argument as that type.
    #[test]
    fn a_call_hinting_a_rust_type_has_its_own_adapter() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(&mut codegen, "(defn f [xs ys] [(rust/std::iter::zip ^\"Vec<i64>\" xs ys) (rust/std::iter::zip xs ys)])").unwrap();
        let zips: Vec<RustCall> = codegen.rust_calls().into_iter().filter(|c| c.path == "std::iter::zip").collect();
        assert_eq!(zips.len(), 2, "{zips:?}");
        let hinted = zips.iter().find(|c| !c.hinted.is_empty()).expect("the hinted call");
        let plain = zips.iter().find(|c| c.hinted.is_empty()).expect("the plain call");
        assert_eq!(hinted.hinted, vec![(1, "Vec<i64>".to_string())]);
        // Its own symbol: the plain call's adapter is not the hinted one's.
        assert_ne!(hinted.symbol, plain.symbol);
        assert!(hinted.symbol.starts_with(&plain.symbol), "{} {}", hinted.symbol, plain.symbol);
    }

    /// A call passing literals knows their kinds and is a call of its own;
    /// one passing values only running tells the kinds of is the plain call.
    #[test]
    fn a_call_passing_literals_knows_their_kinds() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(&mut codegen, "(defn f [xs] [(rust/std::iter::zip [1 2] #{\"a\"}) (rust/std::iter::zip xs []) (rust/std::iter::zip xs [1 \"a\"])])").unwrap();
        let zips: Vec<RustCall> = codegen.rust_calls().into_iter().filter(|c| c.path == "std::iter::zip").collect();
        let known: BTreeSet<Vec<(usize, String)>> = zips.iter().map(|c| c.known.clone()).collect();
        let kinds = |k: &[(usize, &str)]| k.iter().map(|(at, kind)| (*at, kind.to_string())).collect::<Vec<_>>();
        assert_eq!(
            known,
            BTreeSet::from([kinds(&[(1, "Collected:Long"), (2, "Collected:String")]), kinds(&[(2, "Collected:")]), Vec::new()]),
            "{zips:?}"
        );
        let symbols: BTreeSet<&str> = zips.iter().map(|c| c.symbol.as_str()).collect();
        assert_eq!(symbols.len(), 3, "{zips:?}");
    }

    /// A local bound to a value of a known kind is that kind wherever it is
    /// read, and so is what the compiler proves a number; a parameter, a
    /// loop local a `recur` may pass anything, and a local shadowing one are
    /// not.
    #[test]
    fn a_call_passing_known_locals_knows_their_kinds() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn f [x ^long n]
               (let [i 1 s \"a\" v [i 2] w v d (* 2.0 n)]
                 [(rust/geo::a v [s]) (rust/geo::b w x) (rust/geo::c (+ n i) d (< i n))
                  (let [v x] (rust/geo::d v))
                  (loop [j 0] (if (rust/geo::e j) (recur (str j)) j))]))",
        )
        .unwrap();
        let known = |path: &str| -> Vec<Vec<(usize, String)>> {
            codegen.rust_calls().into_iter().filter(|c| c.path == path).map(|c| c.known).collect()
        };
        let kinds = |k: &[(usize, &str)]| vec![k.iter().map(|(at, kind)| (*at, kind.to_string())).collect::<Vec<_>>()];
        assert_eq!(known("geo::a"), kinds(&[(1, "Collected:Long"), (2, "Collected:String")]));
        assert_eq!(known("geo::b"), kinds(&[(1, "Collected:Long")]));
        assert_eq!(known("geo::c"), kinds(&[(1, "Long"), (2, "Double"), (3, "Bool")]));
        assert_eq!(known("geo::d"), kinds(&[]));
        assert_eq!(known("geo::e"), kinds(&[]));
    }

    /// An argument that is what a Rust call returned (the call itself, a
    /// local bound to it, or it dereferenced) is known as that call's value,
    /// by the call's adapter, in a closure capturing the local too; a
    /// parameter, or a local bound to anything else, is not.
    #[test]
    fn a_call_passing_what_a_rust_call_returned_knows_which_call() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn f [x]
               (let [addr (rust/geo::addr x) later (rust/geo::later x) y (str x)]
                 [(rust/geo::a addr) (rust/geo::b @later) (rust/geo::c (rust/geo::addr x)) (rust/geo::d x y)
                  (let [again addr] (rust/geo::e again))
                  (fn [] (rust/geo::g addr))
                  (let [s \"a\"] (fn [] (rust/geo::h s)))
                  (__clorus_method_call x \"push\" [addr])]))",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let symbol = |path: &str| calls.iter().find(|c| c.path == path).map(|c| c.symbol.clone()).expect(path);
        let known = |path: &str| -> Vec<(usize, String)> { calls.iter().find(|c| c.path == path).map(|c| c.known.clone()).expect(path) };
        let returned = |path: &str| vec![(1, format!("{RETURNED_KIND}{}", symbol(path)))];
        assert_eq!(known("geo::a"), returned("geo::addr"));
        assert_eq!(known("geo::b"), returned("geo::later"));
        assert_eq!(known("geo::c"), returned("geo::addr"));
        assert_eq!(known("geo::d"), Vec::new());
        assert_eq!(known("geo::e"), returned("geo::addr"));
        assert_eq!(known("geo::g"), returned("geo::addr"), "a closure's capture is the local it captures");
        assert_eq!(known("geo::h"), vec![(1, "String".to_string())]);
        assert_eq!(known("push"), Vec::new(), "a method passes every handle type: a source would add nothing");
    }

    /// A call records which of its functions do not say what they return,
    /// for the bridge to say which to hint should it not settle the call.
    #[test]
    fn a_call_records_the_functions_that_do_not_say_what_they_return() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.set_rust_bridge(Box::new(|_| Ok(())));
        compile(
            &mut codegen,
            "(defn make [] 1)
             (defn f [cx d] (__clorus_method_call cx \"open-window\" [1 (fn [w cx] (__clorus_method_call cx \"new\" [(fn [_] (make))]))])
                            (__clorus_method_call cx \"new\" [(fn [_] (__clorus_method_call d \"flex\" []))]))",
        )
        .unwrap();
        let calls = codegen.rust_calls();
        let untold = |m: &str| -> Vec<Vec<usize>> {
            let mut u: Vec<Vec<usize>> = calls.iter().filter(|c| c.method_name() == Some(m)).map(|c| c.untold.clone()).collect();
            u.sort();
            u
        };
        // open-window's function says: it returns what .new does.
        assert_eq!(untold("open-window"), vec![Vec::<usize>::new()]);
        // One .new's function returns (make), which says nothing; the other's
        // returns what .flex does.
        assert_eq!(untold("new"), vec![vec![], vec![1]]);
        assert_eq!(untold("flex"), vec![Vec::<usize>::new()]);
    }

    #[test]
    fn a_call_through_an_imported_path_records_its_adapter_once() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        compile(
            &mut codegen,
            "(ns app (:rust [uuid::Uuid] [serde-json :as json]))
             (Uuid/new-v4) (Uuid/new-v4) (Uuid/parse-str \"x\")
             (json/to-string 1) (rust/std::env::var \"HOME\")",
        )
        .unwrap();
        let paths: Vec<(String, usize)> = codegen.rust_calls().into_iter().map(|c| (c.path, c.arity)).collect();
        for expected in [
            ("uuid::Uuid::new_v4", 0),
            ("uuid::Uuid::parse_str", 1),
            ("serde_json::to_string", 1),
            ("std::env::var", 1),
        ] {
            assert!(paths.contains(&(expected.0.to_string(), expected.1)), "{expected:?} in {paths:?}");
        }
        assert_eq!(paths.len(), 4, "the same call is one adapter: {paths:?}");
    }

    #[test]
    fn calling_rust_without_a_bridge_says_what_is_needed() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        compile(&mut codegen, "(rust/std::env::var \"HOME\")").unwrap();
        let error = codegen.prepare_rust_calls().unwrap_err();
        assert!(error.contains("std::env::var calls Rust, which needs the Rust bridge"), "{error}");
    }

    #[test]
    fn the_hook_is_given_each_new_adapter_once() {
        let context = inkwell::context::Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = seen.clone();
        codegen.set_rust_bridge(Box::new(move |calls| {
            record.borrow_mut().extend(calls.iter().map(|c| c.path.clone()));
            Ok(())
        }));
        compile(&mut codegen, "(rust/std::env::var \"A\")").unwrap();
        codegen.prepare_rust_calls().unwrap();
        compile(&mut codegen, "(rust/std::env::var \"B\") (rust/std::process::id)").unwrap();
        codegen.prepare_rust_calls().unwrap();
        codegen.prepare_rust_calls().unwrap();
        assert_eq!(*seen.borrow(), vec!["std::env::var".to_string(), "std::process::id".to_string()]);
    }

    #[test]
    fn an_import_goes_by_its_last_segment_and_dashes_are_rust_underscores() {
        assert_eq!(rust_import_alias("uuid::Uuid", None), "Uuid");
        assert_eq!(rust_import_alias("serde_json", Some("json")), "json");
        assert_eq!(rust_import_alias("std::collections::HashMap", None), "HashMap");
        assert_eq!(rust_import_alias("serde-json", None), "serde-json");
        assert_eq!(rust_name("new-v4"), "new_v4");
    }
}
