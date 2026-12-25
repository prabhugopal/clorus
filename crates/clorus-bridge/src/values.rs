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

/// How many arguments the function `call` names takes, from what `rustc`
/// said of the probe: an error for a function that is generic, or that is
/// not a function `rustc` knows.
pub(super) fn settle(call: &clorus::RustCall, said: &str) -> Result<usize, String> {
    if let Some((params, _)) = interface::signature(said) {
        return Ok(params.len());
    }
    if !interface::generic_parameters(said).is_empty() || said.contains("found fn item") {
        return Err(format!(
            "{} is generic, so it cannot be a value: Clorus finds its argument types at a call; \
             call it in a function, as #({} %)",
            call.path,
            qualified(&call.path)
        ));
    }
    let why = said
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("error").map(|rest| rest.trim_start_matches(|c: char| c != ':')))
        .map(|rest| rest.trim_start_matches(':').trim().to_string())
        .unwrap_or_else(|| "rustc says it is not a function".to_string());
    Err(format!("{} cannot be a value: {why}", call.path))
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

    fn said(found: &str) -> String {
        format!("error[E0308]: mismatched types\n  = note: expected unit type `()`\n          found fn item `{found}`\n")
    }

    #[test]
    fn a_function_value_takes_as_many_arguments_as_rustc_says() {
        let call = clorus::RustCall::value("geo::sleep_ms");
        let (name, probe) = probe_source(&call);
        assert!(probe.contains(&format!("mod {name}")) && probe.contains("let _: () = ::geo::sleep_ms;"), "{probe}");
        assert_eq!(settle(&call, &said("fn(u64) -> u64 {geo::sleep_ms}")), Ok(1));
        assert_eq!(settle(&call, &said("fn() -> Point {Point::origin}")), Ok(0));
        let generic = settle(&call, &said("fn(_) -> String {geo::shout::<_>}")).unwrap_err();
        assert!(generic.contains("is generic") && generic.contains("#(rust/geo::sleep-ms %)"), "{generic}");
        let missing = settle(&call, "error[E0425]: cannot find value `nope` in crate `geo`\n").unwrap_err();
        assert_eq!(missing, "geo::sleep_ms cannot be a value: cannot find value `nope` in crate `geo`");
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
