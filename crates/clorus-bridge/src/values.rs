//! A Rust function used as a value, as Clojure uses `str/join` in `(map
//! str/join xs)`: `(mapv g/sleep-ms [300 300])`, `(map Point/new xs ys)`.
//!
//! The program's code calls the value's adapter, which returns a Clorus
//! function. To make one, the bridge needs the function's arity, which only
//! `rustc` knows: a probe asks for the function's type (`let _: () =
//! ::geo::area;`), and the error says it (`fn(f64, f64) -> f64`). The
//! adapter then holds an ordinary adapter calling the function with that
//! many arguments, and a function of the runtime's call-frame convention
//! calling it, which the Clorus function is made of.
//!
//! A generic function cannot be a value: the types of its arguments are
//! known at a call, from the arguments, which a value has none of.
//!
//! A path to a constant (`FontWeight::BOLD`, `f64::consts::PI`) is its
//! value, as Clojure's `Math/PI` is a static field's: `rustc` names a type
//! that is no function's, and the adapter returns the constant, as any
//! returned value is, its type one whose methods the program can call.

use super::*;

/// The probe asking `rustc` for the type of the function `call` names, and
/// its name.
pub(super) fn probe_source(call: &clorus::RustCall) -> (String, String) {
    let name = format!("{}_value", call.symbol);
    let source = format!(
        "#[allow(dead_code)]\nmod {name} {{\n    fn signature() {{ let _: () = ::{path}; }}\n}}\n",
        path = call.path
    );
    (name, source)
}

/// What a path used as a value is.
#[derive(Debug, PartialEq)]
pub(super) enum Valued {
    /// A function taking this many arguments.
    Function(usize),
    /// A constant.
    Constant,
}

/// What the path `call` names is, from what `rustc` said of the probe: a
/// function (how many arguments it takes) or a constant, or an error for a
/// function that is generic, or a path `rustc` does not know.
pub(super) fn settle(call: &clorus::RustCall, rejected: &Rejected) -> Result<Valued, String> {
    let said = rejected.said.as_str();
    if let Some((params, _)) = interface::signature(said) {
        return Ok(Valued::Function(params.len()));
    }
    // The probe's only error is its own, `()` expected where a type that
    // is no function's was found: a constant's (a function's is a `fn
    // item`, which names no type to be found).
    let only_mismatch = rejected.codes.len() == 1 && rejected.codes.contains("E0308");
    if only_mismatch && rejected.found.as_deref().is_some_and(|found| !uninferred(found)) {
        return Ok(Valued::Constant);
    }
    if !interface::generic_parameters(said).is_empty() || said.contains("found fn item") {
        return Err(format!(
            "{} is generic, so it cannot be a value: Clorus finds its argument types at a call; \
             call it in a function, as #({} %)",
            call.path,
            qualified(&call.path)
        ));
    }
    // rustc's first line of its first error (`cannot find value `nope` in
    // crate `geo``).
    let why = said
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "rustc says it is not a function".to_string());
    Err(format!("{} cannot be a value: {why}", call.path))
}

/// The adapter of `call`, a path to a constant: its value, returned as any
/// call's is.
pub(super) fn constant_source(call: &clorus::RustCall) -> String {
    format!(
        "/// `{path}`, a constant, as a value.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn {symbol}() -> clorus_interop::RawValue {{\n    \
         clorus_interop::call(|| clorus_interop::returned!(::{path}))\n}}\n",
        path = call.path,
        symbol = call.symbol,
    )
}

/// The expression of the constant `call` names, as a candidate type of the
/// program's values (see `methods`).
pub(super) fn constant_expr(call: &clorus::RustCall) -> String {
    format!("::{}", call.path)
}

/// The adapter of `call`, the function at its path as a Clorus function of
/// `arity` arguments.
pub(super) fn source(call: &clorus::RustCall, arity: usize) -> String {
    let mut called = clorus::RustCall::function(&call.path, arity);
    called.symbol = format!("{}_call", call.symbol);
    let arguments: Vec<String> = (0..arity).map(|i| format!("args[{i}]")).collect();
    format!(
        "{adapter}\
         /// `{path}` as a value: a Clorus function of {arity} argument{s}.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn {symbol}() -> clorus_interop::RawValue {{\n    \
         unsafe extern \"C\" fn frame(args: *const clorus_interop::RawValue, n: i32, _: *mut std::ffi::c_void) -> clorus_interop::RawValue {{\n        \
         // The runtime calls it with as many arguments as it takes, and\n        \
         // with none at all (`args` null) when it takes none.\n        \
         let args: &[clorus_interop::RawValue] = if n == 0 {{ &[] }} else {{ std::slice::from_raw_parts(args, n as usize) }};\n        \
         {called}({arguments})\n    }}\n    \
         clorus_interop::function(frame, {arity})\n}}\n",
        adapter = adapter_source(&called),
        path = call.path,
        s = if arity == 1 { "" } else { "s" },
        symbol = call.symbol,
        called = called.symbol,
        arguments = arguments.join(", "),
    )
}

/// The function at `path` as any Clorus program can name it, whatever it
/// imports: `geo::sleep_ms` is `rust/geo::sleep-ms`.
fn qualified(path: &str) -> String {
    let (owner, name) = path.rsplit_once("::").unwrap_or(("", path));
    let name = name.replace('_', "-");
    if owner.is_empty() { format!("rust/{name}") } else { format!("rust/{owner}::{name}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `rustc` says of a probe whose path is the function `found`.
    fn said(found: &str) -> Rejected {
        Rejected {
            said: format!("mismatched types\n  note: expected unit type `()`\n          found fn item `{found}`"),
            codes: BTreeSet::from(["E0308".to_string()]),
            ..Rejected::default()
        }
    }

    #[test]
    fn a_function_value_takes_as_many_arguments_as_rustc_says() {
        let call = clorus::RustCall::value("geo::sleep_ms");
        let (name, probe) = probe_source(&call);
        assert!(probe.contains(&format!("mod {name}")) && probe.contains("let _: () = ::geo::sleep_ms;"), "{probe}");
        assert_eq!(settle(&call, &said("fn(u64) -> u64 {geo::sleep_ms}")), Ok(Valued::Function(1)));
        assert_eq!(settle(&call, &said("fn() -> Point {Point::origin}")), Ok(Valued::Function(0)));
        let generic = settle(&call, &said("fn(_) -> String {geo::shout::<_>}")).unwrap_err();
        assert!(generic.contains("is generic") && generic.contains("#(rust/geo::sleep-ms %)"), "{generic}");
        let missing = Rejected {
            said: "cannot find value `nope` in crate `geo`".to_string(),
            codes: BTreeSet::from(["E0425".to_string()]),
            ..Rejected::default()
        };
        assert_eq!(settle(&call, &missing).unwrap_err(), "geo::sleep_ms cannot be a value: cannot find value `nope` in crate `geo`");
    }

    #[test]
    fn a_path_to_a_constant_is_its_value() {
        let call = clorus::RustCall::value("gpui::FontWeight::BOLD");
        let constant = Rejected {
            said: "mismatched types".to_string(),
            codes: BTreeSet::from(["E0308".to_string()]),
            found: Some("FontWeight".to_string()),
            ..Rejected::default()
        };
        assert_eq!(settle(&call, &constant), Ok(Valued::Constant));
        // Nor one whose type is left to infer.
        let open = Rejected { found: Some("Vec<_>".to_string()), ..constant.clone() };
        assert!(settle(&call, &open).is_err());
        let source = constant_source(&call);
        assert!(source.contains(&format!("pub unsafe extern \"C\" fn {}() -> clorus_interop::RawValue", call.symbol)), "{source}");
        assert!(source.contains("clorus_interop::returned!(::gpui::FontWeight::BOLD)"), "{source}");
        assert_eq!(constant_expr(&call), "::gpui::FontWeight::BOLD");
        // A function is never taken for one.
        assert_eq!(settle(&call, &said("fn(u64) -> u64 {geo::sleep_ms}")), Ok(Valued::Function(1)));
    }

    #[test]
    fn a_function_value_is_a_frame_calling_an_adapter() {
        let call = clorus::RustCall::value("geo::dist");
        let source = source(&call, 2);
        let inner = format!("{}_call", call.symbol);
        assert!(source.contains(&format!("pub unsafe extern \"C\" fn {inner}(")), "{source}");
        assert!(source.contains(&format!("pub unsafe extern \"C\" fn {}() -> clorus_interop::RawValue", call.symbol)), "{source}");
        assert!(source.contains(&format!("{inner}(args[0], args[1])")), "{source}");
        assert!(source.contains("clorus_interop::function(frame, 2)"), "{source}");
        assert_eq!(qualified("geo::Point::new"), "rust/geo::Point::new");
    }
}
