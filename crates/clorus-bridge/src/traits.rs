//! Rust traits a program implements with `reify`, as Clojure implements a
//! Java interface:
//!
//! ```clojure
//! (ns app (:rust [geo::Shape] [geo :as g]))
//! (g/total (reify Shape (area [this] 4.0)))
//! ```
//!
//! For each `reify` of a trait, by the methods it defines, the bridge holds
//! a struct wrapping the Clorus value (`clorus_interop::Reified`) and an
//! impl of the trait whose methods call the reify's back. The trait's
//! methods it leaves out keep their default implementations, which is why
//! two reifies defining other methods are two structs.
//!
//! What the impl is written from is settled by `rustc`, once per reify, in
//! one check (see `probe_source`): a *witness* of each method it defines
//! (`let _: () = <_ as geo::Shape>::area;`) has `rustc` say its signature,
//! and an empty impl has it say which items the trait requires (its
//! methods without defaults, and its associated types, which the reify's
//! values give as Clorus values).
//!
//! Each trait the program reifies also has an enum of its reifies (`Any`,
//! one variant each), implementing the trait by calling the variant's
//! methods: a value of any reify of the trait is one. Each method of the
//! trait that some reify defines is the enum's, calling the variant's (its
//! own, or the trait's default); one that none defines is the trait's
//! default, which calls the enum's others.
//!
//! A reify is then one more way of passing an argument (see `ways`), as
//! its trait's enum: by value, `&`, `&mut` or boxed, for a parameter that
//! is generic (`impl Shape`, `T: Shape`) or a trait object (`&dyn Shape`,
//! `Box<dyn Shape>`); and a collection of reifies as a slice or `Vec` of
//! them (`&[&dyn Shape]`, `Vec<Box<dyn Shape>>`, `&[T]`), whichever the
//! function takes.

use super::*;
use serde::{Deserialize, Serialize};

/// The kind of value passed as a reify, and how an error names it.
pub(super) const REIFIED: (&str, &str) = ("Reified", "a reify of a Rust trait");

/// The "type" a reify is passed as: `<reified>`, how it is passed (`FORMS`),
/// then its trait's module (see `trait_symbol`) and path, each after a `|`.
const WAY: &str = "<reified>";

/// How a reify can be passed, as its trait's enum: by value, borrowed,
/// mutably borrowed or boxed; and a collection of reifies, as a slice of
/// references, a `Vec` of boxes, a slice of boxes, a slice, or a `Vec`.
const FORMS: [&str; 9] = ["", "&", "&mut", "Box", "[&]", "[Box]", "&[Box]", "&[]", "[]"];

/// Whether a form passes a collection of reifies.
fn many(form: &str) -> bool {
    form.contains('[')
}

/// The module of the enum of a trait's reifies.
pub(super) fn trait_symbol(path: &str) -> String {
    format!("clorus_tr_{}", &blake3::hash(path.as_bytes()).to_hex()[..16])
}

/// A method of a reify, as the trait's impl writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Method {
    /// As the program writes it, which its key in the reify is.
    pub name: String,
    /// The value it is called on: `&self`, `&mut self` or `self`.
    pub receiver: String,
    /// Its other parameters' types.
    pub params: Vec<String>,
    /// None when it returns nothing.
    pub returns: Option<String>,
    /// Where it returns `impl Trait`, the type its value is, as a hint on
    /// the method gives it: what the impl's body makes of the Clorus value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concrete: Option<String>,
}

/// What `rustc` settled of a reify: the impl's methods, and the trait's
/// associated types.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub(super) struct Settled {
    pub methods: Vec<Method>,
    pub types: Vec<String>,
}

/// What is settled of the program's reifies, by symbol. Kept until an
/// impl no longer builds (its crate changed), when it is settled again:
/// an impl that builds is one `rustc` checked against the trait.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Traits {
    pub settled: BTreeMap<String, Settled>,
}

pub(super) fn file(target: &Path) -> PathBuf {
    bridge_dir(target).join("traits.json")
}

/// The ways a value can be passed as a reify of one of `traits` (their
/// paths), each trait once.
pub(super) fn ways(traits: &[String]) -> Vec<String> {
    let mut traits = traits.to_vec();
    traits.sort();
    traits.dedup();
    traits
        .iter()
        .flat_map(|path| FORMS.iter().map(move |form| format!("{WAY}{form}|{}|{path}", trait_symbol(path))))
        .collect()
}

/// A way's form, its reify's symbol and its trait's path.
fn parse(ty: &str) -> Option<(&str, &str, &str)> {
    let mut parts = ty.strip_prefix(WAY)?.splitn(3, '|');
    Some((parts.next()?, parts.next()?, parts.next()?))
}

pub(super) fn is_way(ty: &str) -> bool {
    ty.starts_with(WAY)
}

/// The argument passed as the way `ty`, made from `arg` (an expression
/// giving a `&clorus_interop::Arg`).
pub(super) fn argument(ty: &str, arg: &str) -> Option<String> {
    let (form, symbol, _) = parse(ty)?;
    let made = if many(form) { format!("crate::{symbol}::all({arg})?") } else { format!("crate::{symbol}::any({arg})?") };
    Some(wrapped(form, &made))
}

/// The same for code that is type-checked and never run.
pub(super) fn never(ty: &str) -> Option<String> {
    let (form, symbol, _) = parse(ty)?;
    let made = if many(form) {
        format!("clorus_interop::never::<Vec<crate::{symbol}::Any>>()")
    } else {
        format!("clorus_interop::never::<crate::{symbol}::Any>()")
    };
    Some(wrapped(form, &made))
}

/// `value` (an `Any`, or a `Vec` of them for a collection) as `form`
/// passes it. A collection's references and boxes coerce to the trait
/// object the parameter names, `+ Send` or not (`as _`).
fn wrapped(form: &str, value: &str) -> String {
    match form {
        "&" => format!("&{value}"),
        "&mut" => format!("&mut {value}"),
        "Box" => format!("Box::new({value})"),
        "[&]" => format!("&{value}.iter().map(|x| x as _).collect::<Vec<_>>()"),
        "[Box]" => format!("{value}.into_iter().map(|x| Box::new(x) as _).collect::<Vec<_>>()"),
        "&[Box]" => format!("&{value}.into_iter().map(|x| Box::new(x) as _).collect::<Vec<_>>()"),
        // A slice of a generic `T` is inferred only from a slice, not
        // through a `&Vec`'s coercion.
        "&[]" => format!("{value}.as_slice()"),
        _ => value.to_string(),
    }
}

/// Whether the argument `a{i}` is what the way `ty` passes (a reify of
/// its trait, or a collection of them): the guard of a dispatching
/// adapter's arm.
pub(super) fn guard(ty: &str, i: usize) -> Option<String> {
    let (form, symbol, _) = parse(ty)?;
    let check = if many(form) { "reifies_all" } else { "reifies" };
    Some(format!("crate::{symbol}::{check}(a{i})"))
}

/// How an error names what a way passes: `a reify of geo::Shape`.
pub(super) fn described(ty: &str) -> Option<String> {
    parse(ty).map(|(form, _, path)| if many(form) { format!("a collection of reifies of {path}") } else { format!("a reify of {path}") })
}

/// The module of a reify's probe.
fn probe_name(call: &clorus::RustCall) -> String {
    format!("{}_trait", call.symbol)
}

/// The probe settling a reify: a witness of each method it defines, and an
/// empty impl of the trait, for `rustc` to say what the trait requires.
pub(super) fn probe_source(call: &clorus::RustCall) -> (String, String) {
    let name = probe_name(call);
    let mut source = format!("#[allow(dead_code)]\nmod {name} {{\n");
    for (method, _) in &call.reified {
        source.push_str(&format!(
            "    fn witness_{rust}() {{ let _: () = <_ as ::{path}>::{rust}; }}\n",
            rust = rust_name(method),
            path = call.path
        ));
    }
    source.push_str(&format!("    struct Probe;\n    impl ::{} for Probe {{}}\n}}\n", call.path));
    (name, source)
}

/// What `rustc` said of a reify's probe, settled: the impl's methods and
/// associated types; or why the reify cannot implement the trait.
pub(super) fn settle(call: &clorus::RustCall, said: &str) -> Result<Settled, String> {
    // `Point`, not a trait; or no item of the name.
    if let Some(line) = said.lines().find(|l| l.contains("expected trait, found") || l.contains("cannot find trait")) {
        return Err(format!("{} is not a Rust trait the project's crates have: {}", call.path, line.trim()));
    }
    let witnessed = witnessed(said);
    let mut methods = Vec::new();
    for (name, arity) in &call.reified {
        let rust = rust_name(name);
        let Some((generic, signature)) = witnessed.get(&rust) else {
            return Err(format!("{} has no method {rust}", call.path));
        };
        if *generic {
            return Err(format!("{}::{rust} is generic, which a reify's method cannot be (Clorus functions are not monomorphized)", call.path));
        }
        let mut method = method(name, signature).ok_or_else(|| format!("{}::{rust} takes its value as {signature}, which a reify cannot", call.path))?;
        // `-> impl IntoElement`: which type, Rust cannot infer from a
        // Clorus value, so a hint on the method says it.
        if let Some(opaque) = method.returns.as_deref().filter(|r| r.starts_with("impl ")) {
            let Some((_, hint)) = call.hints.iter().find(|(hinted, _)| hinted == name) else {
                return Err(format!(
                    "{}::{rust} returns {opaque}, so which type its value is must be said: hint the method, as (^Type {name} [this ...] ...)",
                    call.path
                ));
            };
            method.concrete = Some(hint.clone());
        }
        if method.params.len() != *arity {
            return Err(format!(
                "{}::{rust} takes {} argument{} besides the value, not {arity}",
                call.path,
                method.params.len(),
                if method.params.len() == 1 { "" } else { "s" }
            ));
        }
        methods.push(method);
    }
    let (required, types, other) = required(said);
    let defined: Vec<String> = call.reified.iter().map(|(name, _)| rust_name(name)).collect();
    let missing: Vec<&String> = required.iter().filter(|m| !defined.contains(m)).collect();
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(|m| m.replace('_', "-")).collect();
        return Err(format!("a reify of {} must define {}, which the trait requires", call.path, names.join(", ")));
    }
    if let Some(item) = other.first() {
        return Err(format!("{} requires {item}, which a reify cannot give", call.path));
    }
    Ok(Settled { methods, types })
}

/// Each method a witness names, by its Rust name: whether it is generic,
/// and its function type (`fn(&_, &str) -> String`, lifetimes left out).
fn witnessed(said: &str) -> BTreeMap<String, (bool, String)> {
    let mut found = BTreeMap::new();
    for part in said.split("found fn item `").skip(1) {
        let Some(item) = part.lines().next().and_then(|l| l.strip_suffix('`')) else { continue };
        let Some((signature, name)) = item.rsplit_once(" {") else { continue };
        let name = name.trim_end_matches('}');
        let generic = name.ends_with("::<_>") || name.contains("::<");
        let method = name.split("::<").next().unwrap_or(name).rsplit("::").next().unwrap_or(name).to_string();
        let signature = signature.strip_prefix("for<").map_or(signature, |s| s.split_once("> ").map_or(s, |(_, rest)| rest));
        found.insert(method, (generic, super::interface::without_lifetimes(signature)));
    }
    found
}

/// A method of the reify `name`, from its function type: the first
/// parameter is the value it is called on.
fn method(name: &str, signature: &str) -> Option<Method> {
    let signature = super::interface::by_prelude_names(signature);
    let (params, returns) = super::interface::split_fn_type(&signature)?;
    let returns = returns.map(str::to_string);
    let mut params = super::interface::split_top_level(params);
    if params.is_empty() {
        return None;
    }
    let receiver = match params.remove(0).as_str() {
        "&_" => "&self",
        "&mut _" => "&mut self",
        "_" => "self",
        _ => return None,
    };
    Some(Method {
        name: name.to_string(),
        receiver: receiver.to_string(),
        params: params.iter().map(|p| in_impl(p)).collect(),
        returns: returns.map(|r| in_impl(&r)),
        concrete: None,
    })
}

/// A type `rustc` wrote of the probed method, as the impl writes it: the
/// implementing type, which `rustc` writes `_` (`&mut Context<_>`,
/// `<_ as Iterator>::Item`), is `Self`.
fn in_impl(ty: &str) -> String {
    let chars: Vec<char> = ty.chars().collect();
    let in_name = |at: Option<&char>| at.is_some_and(|c| c.is_alphanumeric() || *c == '_');
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let alone = *c == '_' && !in_name(i.checked_sub(1).and_then(|j| chars.get(j))) && !in_name(chars.get(i + 1));
        if alone {
            out.push_str("Self");
        } else {
            out.push(*c);
        }
    }
    out
}

/// The body of a method of the impl: the Clorus method called on the
/// value `on` (`self.0`), its value wanted as the hinted type where the
/// method returns `impl Trait`.
fn method_body(method: &Method, on: &str, args: &str) -> String {
    match &method.concrete {
        Some(ty) => format!("clorus_interop::invoked_as!({ty}; {on}, {:?}{args})", method.name),
        None => format!("clorus_interop::invoked!({on}, {:?}{args})", method.name),
    }
}

/// Reifies of one trait whose hints differ for a method returning `impl
/// Trait`, or of which one hints it and another leaves it to the trait's
/// default (whose `impl Trait` is a type of its own): the enum of them all
/// implements the trait with one method, of one type. The first such, as an
/// error at the reify it is found at.
pub(super) fn conflicts(reifies: &[(&clorus::RustCall, &Settled)]) -> Option<(String, String)> {
    let mut seen: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for (call, settled) in reifies {
        for method in &settled.methods {
            let Some(ty) = &method.concrete else { continue };
            match seen.get(method.name.as_str()) {
                Some((first, _)) if first != ty => {
                    return Some((
                        call.symbol.clone(),
                        format!(
                            "{}::{} returns {} here but {first} in another of the program's {} values; Rust's impl of the trait for them all returns one type, so hint them alike",
                            call.path,
                            rust_name(&method.name),
                            ty,
                            call.path
                        ),
                    ))
                }
                Some(_) => {}
                None => {
                    seen.insert(&method.name, (ty, &call.symbol));
                }
            }
        }
    }
    for (call, settled) in reifies {
        for (name, (ty, _)) in &seen {
            if !settled.methods.iter().any(|m| &m.name == name) {
                return Some((
                    call.symbol.clone(),
                    format!(
                        "{path}::{rust} returns {ty} in another of the program's {path} values, but this one leaves it to the trait's default, whose value is a type of its own; Rust's impl of the trait for them all returns one type, so define {name} here too, hinted ^{ty}",
                        path = call.path,
                        rust = rust_name(name),
                    ),
                ));
            }
        }
    }
    None
}

/// What an empty impl of a trait lacks, as `rustc` said: the methods it
/// requires, its associated types, and anything else (constants).
fn required(said: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut methods, mut types, mut other) = (Vec::new(), Vec::new(), Vec::new());
    for part in said.split("implement the missing item: `").skip(1) {
        let Some(item) = part.lines().next().and_then(|l| l.strip_suffix('`')) else { continue };
        let named = |rest: &str| rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("").to_string();
        if let Some(rest) = item.strip_prefix("fn ") {
            methods.push(named(rest));
        } else if let Some(rest) = item.strip_prefix("type ") {
            types.push(named(rest));
        } else {
            other.push(item.split(" = ").next().unwrap_or(item).to_string());
        }
    }
    (methods, types, other)
}

/// The bridge's module for a reify settled as `settled`: its struct, the
/// guard and constructor of an argument of it, and the trait's impl.
pub(super) fn impl_source(call: &clorus::RustCall, settled: &Settled) -> String {
    let path = &call.path;
    let names: Vec<String> = call.reified.iter().map(|(name, _)| format!("{name:?}")).collect();
    let root = path.split("::").next().unwrap_or(path);
    // The types `rustc` names in a signature, by the names its crate gives
    // them.
    let uses = if matches!(root, "std" | "core" | "alloc") { String::new() } else { format!("    use ::{root}::*;\n") };
    let mut items = String::new();
    for ty in &settled.types {
        items.push_str(&format!("        type {ty} = clorus_interop::Owned;\n"));
    }
    for method in &settled.methods {
        let params: Vec<String> = method.params.iter().enumerate().map(|(i, ty)| format!("x{}: {ty}", i + 1)).collect();
        let receiver = std::iter::once(method.receiver.clone()).chain(params).collect::<Vec<_>>().join(", ");
        let returns = method.returns.as_ref().map(|r| format!(" -> {r}")).unwrap_or_default();
        let args: String = (1..=method.params.len()).map(|i| format!(", x{i}")).collect();
        items.push_str(&format!(
            "        fn {rust}({receiver}){returns} {{\n            {body}\n        }}\n",
            rust = rust_name(&method.name),
            body = method_body(method, "self.0", &args),
        ));
    }
    format!(
        "/// A reify of `{path}` defining {defined}.\n\
         pub mod {symbol} {{\n\
         {uses}    #[derive(Clone, Debug)]\n    \
         pub struct Reified(pub clorus_interop::Reified);\n    \
         const METHODS: &[&str] = &[{names}];\n    \
         pub fn reifies(value: clorus_interop::Value<'_>) -> bool {{\n        \
         clorus_interop::reifies(value, {path:?}, METHODS)\n    }}\n    \
         impl clorus_interop::FromCallback for Reified {{\n        \
         fn from_callback(value: clorus_interop::Owned) -> Result<Self, clorus_interop::Error> {{\n            \
         if reifies(value.borrow()) {{\n                \
         Ok(Reified(clorus_interop::Reified::new(value.borrow(), {path:?})))\n            \
         }} else {{\n                \
         Err(clorus_interop::Error::expected({expected:?}, value.borrow()))\n            }}\n        }}\n    }}\n    \
         impl ::{path} for Reified {{\n{items}    }}\n}}\n",
        expected = format!("a value of one of the program's types implementing {path}"),
        defined = call.reified.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", "),
        symbol = call.symbol,
        names = names.join(", "),
    )
}

/// The module of the enum of the reifies of the trait at `path` (each a
/// reify and what is settled of it): the enum, the guards and constructors
/// of an argument of it (one reify, or a collection), and the trait's impl.
pub(super) fn trait_source(path: &str, reifies: &[(&clorus::RustCall, &Settled)]) -> String {
    let symbol = trait_symbol(path);
    let root = path.split("::").next().unwrap_or(path);
    let uses = if matches!(root, "std" | "core" | "alloc") { String::new() } else { format!("    use ::{root}::*;\n") };
    let variants: String = reifies.iter().map(|(call, _)| format!("        {0}(crate::{0}::Reified),\n", call.symbol)).collect();
    let is_one: Vec<String> = reifies.iter().map(|(call, _)| format!("crate::{}::reifies(value)", call.symbol)).collect();
    let made: String = reifies
        .iter()
        .map(|(call, _)| format!("        if crate::{0}::reifies(value) {{\n            return Some(Any::{0}(crate::{0}::Reified(clorus_interop::Reified::new(value, {path:?}))));\n        }}\n", call.symbol))
        .collect();
    // Each method some reify defines, as the first defining it settled it.
    let mut methods: Vec<&Method> = Vec::new();
    for (_, settled) in reifies {
        for method in &settled.methods {
            if !methods.iter().any(|m| m.name == method.name) {
                methods.push(method);
            }
        }
    }
    let mut types: Vec<&String> = reifies.iter().flat_map(|(_, settled)| &settled.types).collect();
    types.sort();
    types.dedup();
    let mut items = String::new();
    for ty in types {
        items.push_str(&format!("        type {ty} = clorus_interop::Owned;\n"));
    }
    for method in methods {
        let rust = rust_name(&method.name);
        let params: Vec<String> = method.params.iter().enumerate().map(|(i, ty)| format!("x{}: {ty}", i + 1)).collect();
        let receiver = std::iter::once(method.receiver.clone()).chain(params).collect::<Vec<_>>().join(", ");
        let returns = method.returns.as_ref().map(|r| format!(" -> {r}")).unwrap_or_default();
        let args: String = (1..=method.params.len()).map(|i| format!(", x{i}")).collect();
        // Each impl's `impl Trait` is a type of its own, so where the
        // method returns one, each arm makes the hinted type itself.
        let arms: String = reifies
            .iter()
            .map(|(call, _)| match method.concrete {
                Some(_) => format!("                Any::{0}(r) => {1},\n", call.symbol, method_body(method, "r.0", &args)),
                None => format!("                Any::{0}(r) => <crate::{0}::Reified as ::{path}>::{rust}(r{args}),\n", call.symbol),
            })
            .collect();
        items.push_str(&format!("        fn {rust}({receiver}){returns} {{\n            match self {{\n{arms}            }}\n        }}\n"));
    }
    format!(
        "/// The reifies of `{path}`, any of them.\n\
         pub mod {symbol} {{\n\
         {uses}    #[derive(Clone, Debug)]\n    \
         pub enum Any {{\n{variants}    }}\n    \
         fn one(value: clorus_interop::Value<'_>) -> Option<Any> {{\n{made}        None\n    }}\n    \
         fn is_one(value: clorus_interop::Value<'_>) -> bool {{\n        {is_one}\n    }}\n    \
         pub fn reifies(raw: clorus_interop::RawValue) -> bool {{\n        \
         is_one(unsafe {{ clorus_interop::Value::from_raw(raw) }})\n    }}\n    \
         pub fn reifies_all(raw: clorus_interop::RawValue) -> bool {{\n        \
         clorus_interop::all_items(unsafe {{ clorus_interop::Value::from_raw(raw) }}, is_one)\n    }}\n    \
         pub fn any(arg: &clorus_interop::Arg) -> Result<Any, clorus_interop::Error> {{\n        \
         one(arg.value()).ok_or_else(|| clorus_interop::Error::expected({what:?}, arg.value()))\n    }}\n    \
         pub fn all(arg: &clorus_interop::Arg) -> Result<Vec<Any>, clorus_interop::Error> {{\n        \
         clorus_interop::items_as(arg, {whats:?}, one)\n    }}\n    \
         impl ::{path} for Any {{\n{items}    }}\n}}\n",
        is_one = is_one.join(" || "),
        what = format!("a reify of {path}"),
        whats = format!("reifies of {path}"),
    )
}

fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

/// Expressions, type-checked and never run, of the types the reifies'
/// methods are lent (`apply(&self, c: &mut Counter)` gives `Counter`): the
/// method called on its impl, with an argument of the type recorded (see
/// `clorus_interop::lend_type`), so the type need not be named.
pub(super) fn lent_exprs(reifies: &[(&clorus::RustCall, &Settled)]) -> Vec<String> {
    let mut exprs = Vec::new();
    for (call, settled) in reifies {
        for method in &settled.methods {
            for (j, param) in method.params.iter().enumerate() {
                if !param.starts_with('&') {
                    continue;
                }
                let args: String = (0..method.params.len())
                    .map(|i| if i == j { ", a".to_string() } else { ", clorus_interop::never()".to_string() })
                    .collect();
                exprs.push(format!(
                    "{{ let lent = clorus_interop::lent_slot(); let _ = || {{ let a = clorus_interop::never(); \
                     let b = clorus_interop::never(); clorus_interop::same_type(&a, &b); \
                     <crate::{symbol}::Reified as ::{path}>::{rust}(clorus_interop::never(){args}); \
                     clorus_interop::lend_type(lent, b); }}; clorus_interop::lent_type(lent) }}",
                    symbol = call.symbol,
                    path = call.path,
                    rust = rust_name(&method.name),
                ));
            }
        }
    }
    exprs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> clorus::RustCall {
        clorus::RustCall::reified("geo::Shape", &[("area".to_string(), 0), ("label".to_string(), 1)], &[])
    }

    /// What `rustc` says of `shape`'s probe, as `rejected` words it.
    const SAID: &str = "mismatched types\n  note: expected unit type `()`\n\
        found fn item `for<'a> fn(&'a _) -> f64 {<_ as Shape>::area}`\n\
        mismatched types\n  note: expected unit type `()`\n\
        found fn item `for<'a, 'b> fn(&'a _, &'b str) -> std::string::String {<_ as Shape>::label}`\n\
        not all trait items implemented, missing: `area`, `scale`\n\
          help: implement the missing item: `fn area(&self) -> f64 { todo!() }`\n\
          help: implement the missing item: `fn scale(&mut self, _: f64) { todo!() }`";

    #[test]
    fn a_reify_is_probed_by_witnesses_of_its_methods_and_an_empty_impl() {
        let (name, source) = probe_source(&shape());
        assert_eq!(name, format!("{}_trait", shape().symbol));
        assert!(source.contains("let _: () = <_ as ::geo::Shape>::area;"), "{source}");
        assert!(source.contains("let _: () = <_ as ::geo::Shape>::label;"), "{source}");
        assert!(source.contains("impl ::geo::Shape for Probe {}"), "{source}");
    }

    /// A view whose `render` returns `impl IntoElement`, as `rustc` says of
    /// its probe, and the reify of it with (or without) a hint saying which.
    const VIEW: &str = "mismatched types\n  note: expected unit type `()`\n\
        found fn item `for<'a, 'b> fn(&'a mut _, &'b mut Context<_>) -> impl IntoElement {<_ as Render>::render}`";

    fn view(hint: Option<&str>) -> clorus::RustCall {
        let hints: Vec<(String, String)> = hint.map(|h| ("render".to_string(), h.to_string())).into_iter().collect();
        clorus::RustCall::reified("ui::Render", &[("render".to_string(), 1)], &hints)
    }

    #[test]
    fn the_implementing_type_rustc_writes_as_an_underscore_is_self() {
        assert_eq!(in_impl("&mut Context<_>"), "&mut Context<Self>");
        assert_eq!(in_impl("<_ as Iterator>::Item"), "<Self as Iterator>::Item");
        assert_eq!(in_impl("&_"), "&Self");
        assert_eq!(in_impl("Vec<my_type>"), "Vec<my_type>");
        assert_eq!(in_impl("(_, u8_)"), "(Self, u8_)");
    }

    #[test]
    fn a_method_returning_impl_trait_takes_its_type_from_a_hint() {
        assert_eq!(
            settle(&view(None), VIEW),
            Err("ui::Render::render returns impl IntoElement, so which type its value is must be said: hint the method, as (^Type render [this ...] ...)".to_string())
        );
        let settled = settle(&view(Some("ui::Div")), VIEW).unwrap();
        assert_eq!(
            settled.methods,
            vec![Method {
                name: "render".into(),
                receiver: "&mut self".into(),
                params: vec!["&mut Context<Self>".into()],
                returns: Some("impl IntoElement".into()),
                concrete: Some("ui::Div".into()),
            }]
        );
        let source = impl_source(&view(Some("ui::Div")), &settled);
        assert!(
            source.contains("fn render(&mut self, x1: &mut Context<Self>) -> impl IntoElement {\n            clorus_interop::invoked_as!(ui::Div; self.0, \"render\", x1)"),
            "{source}"
        );
        // The enum of the trait's values makes the hinted type in each arm,
        // each impl's `impl Trait` being a type of its own.
        let call = view(Some("ui::Div"));
        let source = trait_source("ui::Render", &[(&call, &settled)]);
        assert!(source.contains(&format!("Any::{}(r) => clorus_interop::invoked_as!(ui::Div; r.0, \"render\", x1),", call.symbol)), "{source}");
    }

    #[test]
    fn values_of_one_trait_hinting_a_method_alike_are_one_impl() {
        let (div, svg) = (view(Some("ui::Div")), view(Some("ui::Svg")));
        let (with_div, with_svg) = (settle(&div, VIEW).unwrap(), settle(&svg, VIEW).unwrap());
        assert_eq!(conflicts(&[(&div, &with_div), (&div, &with_div)]), None);
        let (symbol, message) = conflicts(&[(&div, &with_div), (&svg, &with_svg)]).unwrap();
        assert_eq!(symbol, svg.symbol);
        assert!(message.starts_with("ui::Render::render returns ui::Svg here but ui::Div in another"), "{message}");
        // Different hints are different reifies.
        assert_ne!(div.symbol, svg.symbol);
        // One leaving the hinted method to the trait's default cannot share
        // the impl either.
        let plain = view(None);
        let without = Settled { methods: Vec::new(), ..with_div.clone() };
        let (symbol, message) = conflicts(&[(&div, &with_div), (&plain, &without)]).unwrap();
        assert_eq!(symbol, plain.symbol);
        assert!(message.contains("leaves it to the trait's default") && message.ends_with("hinted ^ui::Div"), "{message}");
    }

    #[test]
    fn a_reify_must_define_the_methods_its_trait_requires() {
        assert_eq!(settle(&shape(), SAID), Err("a reify of geo::Shape must define scale, which the trait requires".to_string()));
    }

    #[test]
    fn a_reify_is_settled_from_what_rustc_says_of_its_trait() {
        let said: Vec<&str> = SAID.lines().filter(|line| !line.contains("fn scale")).collect();
        let said = said.join("\n").replace(", `scale`", "");
        let settled = settle(&shape(), &said).unwrap();
        assert_eq!(
            settled.methods,
            vec![
                Method { name: "area".into(), receiver: "&self".into(), params: vec![], returns: Some("f64".into()), concrete: None },
                Method { name: "label".into(), receiver: "&self".into(), params: vec!["&str".into()], returns: Some("String".into()), concrete: None },
            ]
        );
        assert!(settled.types.is_empty());
        let source = impl_source(&shape(), &settled);
        assert!(source.contains(&format!("pub mod {} {{", shape().symbol)), "{source}");
        assert!(source.contains("use ::geo::*;"), "{source}");
        assert!(source.contains("impl ::geo::Shape for Reified {"), "{source}");
        assert!(source.contains("fn area(&self) -> f64 {\n            clorus_interop::invoked!(self.0, \"area\")"), "{source}");
        assert!(source.contains("fn label(&self, x1: &str) -> String {\n            clorus_interop::invoked!(self.0, \"label\", x1)"), "{source}");
        assert!(source.contains("const METHODS: &[&str] = &[\"area\", \"label\"];"), "{source}");
        // The trait's enum calls each variant's methods: those any reify
        // of it defines.
        let named = clorus::RustCall::reified("geo::Shape", &[("area".to_string(), 0), ("name".to_string(), 0)], &[]);
        let name = Settled {
            methods: vec![
                settled.methods[0].clone(),
                Method { name: "name".into(), receiver: "&self".into(), params: vec![], returns: Some("String".into()), concrete: None },
            ],
            types: vec![],
        };
        let source = trait_source("geo::Shape", &[(&shape(), &settled), (&named, &name)]);
        let any = trait_symbol("geo::Shape");
        assert!(source.contains(&format!("pub mod {any} {{")), "{source}");
        assert!(source.contains(&format!("        {0}(crate::{0}::Reified),", shape().symbol)), "{source}");
        assert!(source.contains("impl ::geo::Shape for Any {"), "{source}");
        for method in ["fn area(&self) -> f64", "fn label(&self, x1: &str) -> String", "fn name(&self) -> String"] {
            assert!(source.contains(method), "{method}: {source}");
        }
        assert!(source.contains(&format!("Any::{0}(r) => <crate::{0}::Reified as ::geo::Shape>::label(r, x1),", named.symbol)), "{source}");
    }

    #[test]
    fn an_associated_type_is_a_clorus_value_and_self_its_struct() {
        let next = clorus::RustCall::reified("std::iter::Iterator", &[("next".to_string(), 0)], &[]);
        let said = "found fn item `for<'a> fn(&'a mut _) -> std::option::Option<<_ as std::iter::Iterator>::Item> {<_ as std::iter::Iterator>::next}`\n\
            help: implement the missing item: `type Item = /* Type */;`\n\
            help: implement the missing item: `fn next(&mut self) -> Option<<Self as Iterator>::Item> { todo!() }`";
        let settled = settle(&next, said).unwrap();
        assert_eq!(settled.types, vec!["Item".to_string()]);
        assert_eq!(settled.methods[0].receiver, "&mut self");
        assert_eq!(settled.methods[0].returns.as_deref(), Some("Option<<Self as std::iter::Iterator>::Item>"));
        let source = impl_source(&next, &settled);
        assert!(source.contains("type Item = clorus_interop::Owned;"), "{source}");
        assert!(!source.contains("use ::std::*;"), "{source}");
    }

    #[test]
    fn what_a_reify_cannot_implement_is_said() {
        let generic = clorus::RustCall::reified("geo::Visitor", &[("visit".to_string(), 1)], &[]);
        let said = "found fn item `for<'a> fn(&'a _, _) {<_ as Visitor>::visit::<_>}`";
        assert!(settle(&generic, said).unwrap_err().contains("is generic"));
        let wrong = clorus::RustCall::reified("geo::Shape", &[("areaa".to_string(), 0)], &[]);
        assert_eq!(settle(&wrong, "cannot find method or associated constant `areaa`"), Err("geo::Shape has no method areaa".to_string()));
        let arity = clorus::RustCall::reified("geo::Shape", &[("area".to_string(), 2)], &[]);
        assert_eq!(
            settle(&arity, "found fn item `for<'a> fn(&'a _) -> f64 {<_ as Shape>::area}`"),
            Err("geo::Shape::area takes 0 arguments besides the value, not 2".to_string())
        );
    }

    #[test]
    fn a_reify_names_a_trait() {
        let said = "expected trait, found struct `Point`\n  note: not a trait";
        assert_eq!(
            settle(&shape(), said),
            Err("geo::Shape is not a Rust trait the project's crates have: expected trait, found struct `Point`".to_string())
        );
    }

    #[test]
    fn a_reify_is_passed_as_its_traits_enum_borrowed_boxed_or_in_a_collection() {
        let ways = ways(&["geo::Shape".to_string(), "geo::Shape".to_string()]);
        assert_eq!(ways.len(), FORMS.len());
        let m = trait_symbol("geo::Shape");
        let arg = "&clorus_interop::Arg::new(a1, 1, \"geo::total\")";
        let made = |ty: &str| argument(ty, arg).unwrap();
        assert_eq!(made(&ways[0]), format!("crate::{m}::any({arg})?"));
        assert_eq!(made(&ways[1]), format!("&crate::{m}::any({arg})?"));
        assert_eq!(made(&ways[2]), format!("&mut crate::{m}::any({arg})?"));
        assert_eq!(made(&ways[3]), format!("Box::new(crate::{m}::any({arg})?)"));
        assert_eq!(made(&ways[4]), format!("&crate::{m}::all({arg})?.iter().map(|x| x as _).collect::<Vec<_>>()"));
        assert_eq!(made(&ways[5]), format!("crate::{m}::all({arg})?.into_iter().map(|x| Box::new(x) as _).collect::<Vec<_>>()"));
        assert_eq!(made(&ways[7]), format!("crate::{m}::all({arg})?.as_slice()"));
        assert_eq!(made(&ways[8]), format!("crate::{m}::all({arg})?"));
        assert_eq!(never(&ways[1]).unwrap(), format!("&clorus_interop::never::<crate::{m}::Any>()"));
        assert_eq!(guard(&ways[0], 2).unwrap(), format!("crate::{m}::reifies(a2)"));
        assert_eq!(guard(&ways[4], 1).unwrap(), format!("crate::{m}::reifies_all(a1)"));
        assert_eq!(described(&ways[3]).unwrap(), "a reify of geo::Shape");
        assert_eq!(described(&ways[5]).unwrap(), "a collection of reifies of geo::Shape");
        assert!(is_way(&ways[2]) && !is_way("&str"));
    }
}
