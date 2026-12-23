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
//! A reify is then one more way of passing an argument (see `ways`): by
//! value, `&`, `&mut` or boxed, for a parameter that is generic
//! (`impl Shape`, `T: Shape`) or a trait object (`&dyn Shape`, `Box<dyn
//! Shape>`), whichever the function takes.

use super::*;
use serde::{Deserialize, Serialize};

/// The kind of value passed as a reify, and how an error names it.
pub(super) const REIFIED: (&str, &str) = ("Reified", "a reify of a Rust trait");

/// The "type" a reify is passed as: `<reified>`, how it is passed (`FORMS`),
/// then its struct's symbol and its trait's path, each after a `|`.
const WAY: &str = "<reified>";

/// How a reify can be passed: as its struct, borrowed, mutably borrowed,
/// or boxed.
const FORMS: [&str; 4] = ["", "&", "&mut", "Box"];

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

/// The ways a value can be passed as one of `reified` (each a reify's
/// symbol and its trait's path).
pub(super) fn ways(reified: &[(String, String)]) -> Vec<String> {
    reified
        .iter()
        .flat_map(|(symbol, path)| FORMS.iter().map(move |form| format!("{WAY}{form}|{symbol}|{path}")))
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
    let made = format!("crate::{symbol}::of({arg})?");
    Some(wrapped(form, &made))
}

/// The same for code that is type-checked and never run.
pub(super) fn never(ty: &str) -> Option<String> {
    let (form, symbol, _) = parse(ty)?;
    Some(wrapped(form, &format!("clorus_interop::never::<crate::{symbol}::Reified>()")))
}

fn wrapped(form: &str, value: &str) -> String {
    match form {
        "&" => format!("&{value}"),
        "&mut" => format!("&mut {value}"),
        "Box" => format!("Box::new({value})"),
        _ => value.to_string(),
    }
}

/// Whether the argument `a{i}` is a value of the reify the way `ty` passes:
/// the guard of a dispatching adapter's arm.
pub(super) fn guard(ty: &str, i: usize) -> Option<String> {
    let (_, symbol, _) = parse(ty)?;
    Some(format!("crate::{symbol}::reifies(a{i})"))
}

/// How an error names what a way passes: `a reify of geo::Shape`.
pub(super) fn described(ty: &str) -> Option<String> {
    parse(ty).map(|(_, _, path)| format!("a reify of {path}"))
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
        let method = method(name, signature).ok_or_else(|| format!("{}::{rust} takes its value as {signature}, which a reify cannot", call.path))?;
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
    let inner = signature.strip_prefix("fn(")?;
    let (params, returns) = match inner.rsplit_once(") -> ") {
        Some((params, returns)) => (params, Some(returns.to_string())),
        None => (inner.strip_suffix(')')?, None),
    };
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
    let in_impl = |ty: &str| ty.replace("<_ as ", "<Self as ");
    Some(Method {
        name: name.to_string(),
        receiver: receiver.to_string(),
        params: params.iter().map(|p| in_impl(p)).collect(),
        returns: returns.map(|r| in_impl(&r)),
    })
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
            "        fn {rust}({receiver}){returns} {{\n            clorus_interop::invoked!(self.0, {name:?}{args})\n        }}\n",
            rust = rust_name(&method.name),
            name = method.name,
        ));
    }
    format!(
        "/// A reify of `{path}` defining {defined}.\n\
         pub mod {symbol} {{\n\
         {uses}    #[derive(Clone, Debug)]\n    \
         pub struct Reified(pub clorus_interop::Reified);\n    \
         const METHODS: &[&str] = &[{names}];\n    \
         pub fn reifies(raw: clorus_interop::RawValue) -> bool {{\n        \
         clorus_interop::reifies(unsafe {{ clorus_interop::Value::from_raw(raw) }}, {path:?}, METHODS)\n    }}\n    \
         pub fn of(arg: &clorus_interop::Arg) -> Result<Reified, clorus_interop::Error> {{\n        \
         clorus_interop::reified(arg, {path:?}, METHODS).map(Reified)\n    }}\n    \
         impl ::{path} for Reified {{\n{items}    }}\n}}\n",
        defined = call.reified.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", "),
        symbol = call.symbol,
        names = names.join(", "),
    )
}

fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> clorus::RustCall {
        clorus::RustCall::reified("geo::Shape", &[("area".to_string(), 0), ("label".to_string(), 1)])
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
                Method { name: "area".into(), receiver: "&self".into(), params: vec![], returns: Some("f64".into()) },
                Method { name: "label".into(), receiver: "&self".into(), params: vec!["&str".into()], returns: Some("String".into()) },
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
    }

    #[test]
    fn an_associated_type_is_a_clorus_value_and_self_its_struct() {
        let next = clorus::RustCall::reified("std::iter::Iterator", &[("next".to_string(), 0)]);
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
        let generic = clorus::RustCall::reified("geo::Visitor", &[("visit".to_string(), 1)]);
        let said = "found fn item `for<'a> fn(&'a _, _) {<_ as Visitor>::visit::<_>}`";
        assert!(settle(&generic, said).unwrap_err().contains("is generic"));
        let wrong = clorus::RustCall::reified("geo::Shape", &[("areaa".to_string(), 0)]);
        assert_eq!(settle(&wrong, "cannot find method or associated constant `areaa`"), Err("geo::Shape has no method areaa".to_string()));
        let arity = clorus::RustCall::reified("geo::Shape", &[("area".to_string(), 2)]);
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
    fn a_reify_is_passed_as_its_struct_borrowed_or_boxed() {
        let ways = ways(&[("clorus_rt_1".to_string(), "geo::Shape".to_string())]);
        assert_eq!(ways.len(), 4);
        let arg = "&clorus_interop::Arg::new(a1, 1, \"geo::total\")";
        let made = |ty: &str| argument(ty, arg).unwrap();
        assert_eq!(made(&ways[0]), format!("crate::clorus_rt_1::of({arg})?"));
        assert_eq!(made(&ways[1]), format!("&crate::clorus_rt_1::of({arg})?"));
        assert_eq!(made(&ways[2]), format!("&mut crate::clorus_rt_1::of({arg})?"));
        assert_eq!(made(&ways[3]), format!("Box::new(crate::clorus_rt_1::of({arg})?)"));
        assert_eq!(never(&ways[1]).unwrap(), "&clorus_interop::never::<crate::clorus_rt_1::Reified>()");
        assert_eq!(guard(&ways[0], 2).unwrap(), "crate::clorus_rt_1::reifies(a2)");
        assert_eq!(described(&ways[3]).unwrap(), "a reify of geo::Shape");
        assert!(is_way(&ways[2]) && !is_way("&str"));
    }
}
