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
}

impl RustCall {
    /// A call of the function at `path` with `arity` arguments.
    pub fn function(path: &str, arity: usize) -> Self {
        let symbol = format!("clorus_rs_{:016x}", fnv1a(&format!("fn {path}/{arity}")));
        RustCall { symbol, path: path.to_string(), arity, method: None }
    }

    /// A call of the method the program calls `name`, with `arity`
    /// arguments besides the value it is called on.
    pub fn method(name: &str, arity: usize) -> Self {
        let symbol = format!("clorus_rm_{:016x}", fnv1a(&format!("method {name}/{arity}")));
        RustCall { symbol, path: rust_name(name), arity, method: Some(name.to_string()) }
    }

    pub fn is_method(&self) -> bool {
        self.method.is_some()
    }
}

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

/// A Rust name from a Clorus one: Rust names cannot hold a `-`, so a
/// Clojure-style `new-v4` is `new_v4`.
pub(super) fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

/// The path an import names, and the alias it goes by: `uuid::Uuid` is
/// `Uuid` unless `:as` says otherwise, as Rust's `use uuid::Uuid` binds it.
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
        hook(&calls).map_err(|errors| {
            // Each one where the program makes the call.
            errors
                .into_iter()
                .map(|error| match error.symbol.as_ref().and_then(|symbol| self.rust_call_sites.get(symbol)) {
                    Some(site) => format!("{site}: {}", error.message),
                    None => error.message,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    /// Every adapter the program calls, for a build ahead of time to link.
    pub fn rust_calls(&self) -> Vec<RustCall> {
        self.rust_calls.values().cloned().collect()
    }

    /// Whether the program calls a Rust function: then it links a bridge
    /// (a method is only ever called on a value one returned).
    pub fn calls_rust(&self) -> bool {
        self.rust_calls.values().any(|call| !call.is_method())
    }

    /// Record `(.name target args…)`, a call of `__clorus_method_call` with
    /// its name and arguments as written, for the bridge to register on the
    /// Rust types that have the method. Only with a bridge to build it.
    pub(super) fn record_rust_method(&mut self, args: &[Expr]) {
        if self.rust_bridge.is_none() {
            return;
        }
        let [_, Expr::String(name), Expr::Vector(arguments)] = args else { return };
        let call = RustCall::method(name, arguments.len());
        self.record_rust_call(&call);
    }

    fn record_rust_call(&mut self, call: &RustCall) {
        if !self.rust_calls.contains_key(&call.symbol) {
            self.rust_calls.insert(call.symbol.clone(), call.clone());
            self.rust_calls_new.push(call.clone());
        }
        if self.position.is_known() && !self.source_file.is_empty() && !self.rust_call_sites.contains_key(&call.symbol) {
            let site = format!("{}:{}:{}", self.source_file, self.position.line, self.position.column);
            self.rust_call_sites.insert(call.symbol.clone(), site);
        }
    }

    /// The Rust path `namespace/name` calls, when `namespace` is an alias
    /// of a Rust path or `rust` itself (`rust/std::env::var`).
    pub(super) fn rust_call_path(&self, namespace: &str, name: &str) -> Option<String> {
        if namespace == "rust" && name.contains("::") {
            return Some(name.split("::").map(rust_name).collect::<Vec<_>>().join("::"));
        }
        let target = self.namespace.aliases.get(namespace)?;
        let path = target.strip_prefix(RUST_PATH_PREFIX)?;
        Some(format!("{path}::{}", rust_name(name)))
    }

    /// `(path args...)`: a call of the Rust function at `path`, through its
    /// adapter.
    pub(super) fn compile_rust_bridge_call(&mut self, path: &str, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let call = RustCall::function(path, args.len());
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = match self.module.get_function(&call.symbol) {
            Some(function) => function,
            None => {
                let params: Vec<inkwell::types::BasicMetadataTypeEnum> = (0..call.arity).map(|_| ptr.into()).collect();
                self.module.add_function(&call.symbol, ptr.fn_type(&params, false), None)
            }
        };
        self.record_rust_call(&call);
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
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
        assert_eq!(rust_name("new-v4"), "new_v4");
    }
}
