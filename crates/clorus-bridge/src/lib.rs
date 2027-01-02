//! A project's Rust bridge: the one library holding every adapter the
//! program calls Rust through (see `clorus-interop`), built by Cargo
//! against the project's `[rust-dependencies]`.
//!
//! It is a generated crate under the target directory, `clorus-bridge`:
//! its `Cargo.toml` names the project's Rust dependencies as Cargo specs,
//! and `clorus-interop`; its `lib.rs` is the adapters. Cargo resolves,
//! fetches and compiles everything, and keeps the crate's `Cargo.lock`, so
//! the versions stay what they were resolved to until `cargo update`.
//!
//! A build is cached: its key is a hash of everything the library depends
//! on (the generated sources, the lock file, the sources of path
//! dependencies, the Rust compiler's version and the bridge ABI). When the
//! key matches the last build's, the library is used as it is and Cargo is
//! not run at all: an edit to a program that makes no new kind of Rust call
//! never waits for `rustc`.
//!
//! The JIT loads the project's crates once per process, as a Rust `dylib`
//! of their own (`clorus_deps`, built for one set of dependencies), and
//! each build's adapters as a small Rust `dylib` linking it: a crate's
//! statics and load-time registrations exist once however often the bridge
//! is rebuilt. Each build's library is kept under a name with its key, so a
//! REPL that has one loaded can load the next beside it; a library is never
//! unloaded, as values it made may still be alive. An executable links one
//! static library of the adapters and the crates (`build_static`).

mod adapters;
mod building;
mod dependency;
mod host;
mod layout;
mod local_packages;
mod loading;
mod rejection;
mod ways;
pub mod interface;
mod methods;
mod parallel;
pub mod native;
mod returns;
mod traits;
mod values;

pub use dependency::{InterfaceSpec, RustDependency};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The name of the generated crate, and of its library.
const CRATE: &str = "clorus_bridge";

/// What a bridge is built from.
#[derive(Debug, Default, Clone)]
pub struct BridgeSpec {
    /// The project's Rust dependencies, by the name code imports them by,
    /// with paths absolute.
    pub dependencies: BTreeMap<String, RustDependency>,
    /// Adapters, by their exported symbol: each one Rust item (a function
    /// with `#[no_mangle]`, and any statics it uses).
    pub adapters: BTreeMap<String, String>,
    /// Statements the library's initializer runs once the runtime's table
    /// is installed: registering methods (see `methods`).
    pub registrations: Vec<String>,
}

/// A built bridge library.
#[derive(Debug, Clone, PartialEq)]
pub struct Bridge {
    /// For the JIT to load.
    pub dynamic_lib: PathBuf,
    /// The dependency library it links (see `DEPS_CRATE`): loaded first,
    /// once per process.
    pub deps_lib: PathBuf,
    /// Whether this call ran Cargo (false: the last build was current).
    pub built: bool,
}

/// The directory the bridge crate lives in.
pub fn bridge_dir(target: &Path) -> PathBuf {
    target.join("clorus-bridge")
}

use adapters::*;
use building::*;
use host::*;
use layout::*;
use rejection::*;
use ways::*;
pub use building::{build, build_static, cannot_run, check, rust_build_area, while_waiting_for_cargo};
pub use parallel::{as_rustc_wrapper, check_in_parallel_with};
pub use host::BridgeHost;
pub use loading::{load, load_dynamic_library, LoadedBridge};
pub use adapters::adapter_source;
pub use rejection::{BuildError, Rejected};

#[cfg(test)]
mod tests {
    use super::*;


    /// An error at one argument may hide another's: the probes passing the
    /// first as it takes find the second, which is settled with it.
    #[test]
    fn probes_finding_another_argument_widen_what_is_settled() {
        let first = Rejected { open: BTreeSet::from([1]), ..Rejected::default() };
        let closure = Rejected { open: BTreeSet::from([2]), ..Rejected::default() };
        let wider = first.widened([&first, &closure]).expect("argument 2 found");
        assert_eq!(wider.passed(), vec![1, 2]);
        // Nothing new: nothing to probe again.
        assert!(wider.widened([&first, &closure]).is_none());
        // A copy stays a copy.
        let copied = Rejected { copied: BTreeSet::from([1]), ..Rejected::default() };
        assert_eq!(copied.widened([&first]), None);
    }

    /// A method of a trait not in scope: `rustc`'s E0599, whose help
    /// suggests the import, as cargo's JSON gives it.
    #[test]
    fn the_traits_rustc_suggests_importing_are_kept() {
        let diagnostic = serde_json::json!({
            "reason": "compiler-message",
            "message": {
                "level": "error",
                "message": "no method named `bg` found for struct `Div` in the current scope",
                "code": { "code": "E0599" },
                "spans": [{ "file_name": "src/lib.rs", "is_primary": true, "line_start": 3, "byte_start": 0, "label": null, "text": [] }],
                "children": [
                    { "level": "help", "message": "items from traits can only be used if the trait is in scope", "spans": [] },
                    { "level": "help", "message": "trait `Styled` which provides `bg` is implemented but not in scope; perhaps you want to import it",
                      "spans": [
                          { "suggested_replacement": "use gpui::Styled;\n" },
                          { "suggested_replacement": "use gpui::Styled;\n" }
                      ] },
                    { "level": "help", "message": "there is a method `b` with a similar name", "spans": [{ "suggested_replacement": "b" }] }
                ]
            }
        });
        let lines = vec![(1, 5, "e_t5_exists".to_string())];
        let error = rejected(&diagnostic.to_string(), "", "", &lines);
        let said = &error.adapters["e_t5_exists"];
        assert_eq!(said.imports, vec!["gpui::Styled".to_string()]);
        assert_eq!(said.codes, BTreeSet::from(["E0599".to_string()]));
        assert!(said.said.contains("perhaps you want to import it"), "{}", said.said);
    }
    /// A string given where Rust takes a `&'static str`: `rustc`'s E0716
    /// at the argument, which is passed interned, not a borrow of the
    /// call's value refusing it.
    #[test]
    fn an_argument_that_must_be_static_is_passed_interned() {
        let lib_rs = "    v.debug_bounds(clorus_interop::arg_at(&clorus_interop::Arg::new(a1, 1, \"debug_bounds\"))?)\n";
        let at = lib_rs.find("clorus_interop::Arg::new").unwrap();
        let diagnostic = serde_json::json!({
            "reason": "compiler-message",
            "message": {
                "level": "error",
                "message": "temporary value dropped while borrowed",
                "code": { "code": "E0716" },
                "spans": [
                    { "file_name": "src/lib.rs", "is_primary": true, "line_start": 1, "byte_start": at, "label": "creates a temporary value which is freed while still in use", "text": [] },
                    { "file_name": "src/lib.rs", "is_primary": false, "line_start": 1, "byte_start": 4, "label": "argument requires that borrow lasts for `'static`", "text": [] }
                ],
                "children": [
                    { "level": "note", "message": "requirement that the value outlives `'static` introduced here", "spans": [] }
                ]
            }
        });
        let lines = vec![(1, 1, "debug_t9_Lent".to_string())];
        let said = &rejected(&diagnostic.to_string(), "", lib_rs, &lines).adapters["debug_t9_Lent"];
        assert_eq!(said.statics, BTreeSet::from([1]));
        assert!(!said.borrows(), "the call's value borrows nothing");
        assert_eq!(said.passed(), vec![1]);
        let ways = ways_at(1, &said.passing(&[], false));
        assert_eq!(ways, vec![(PASSED_AS[0].0, STATIC_STR.to_string())], "a string, interned");
        let args = arguments("debug_bounds", 1, &[1], &[STATIC_STR]);
        assert!(args[0].starts_with("clorus_interop::interned("), "{}", args[0]);
        // A value Clorus would hold that borrows the argument (`evens`'
        // iterator): `clorus_interop`'s code requires `'static`, not the
        // call. It borrows, and is no `&'static str`.
        let mut held = diagnostic.clone();
        held["message"]["spans"][1]["file_name"] = serde_json::json!("/clorus/crates/clorus-interop/src/returning.rs");
        let said = &rejected(&held.to_string(), "", lib_rs, &lines).adapters["debug_t9_Lent"];
        assert!(said.statics.is_empty() && said.borrows(), "{said:?}");
    }

    #[test]
    fn a_function_is_passed_as_a_closure_of_the_shape_rust_takes() {
        // Its parameters' and return types are the bound's; or it returns
        // the Clorus value, where the bound leaves that open.
        assert_eq!(
            closure("f", &format!("{CLOSURE}2")),
            "{ let function: clorus_interop::Function = f; move |x1, x2| { clorus_interop::called!(function, x1, x2) } }"
        );
        assert_eq!(
            closure("f", &format!("{CLOSURE}0{RETURNING_VALUE}")),
            "{ let function: clorus_interop::Function = f; move || -> clorus_interop::Owned { clorus_interop::called!(function) } }"
        );
        // Returning a future for `Fn(T) -> Fut`; async, for `AsyncFn(T) -> U`.
        let callback = "clorus_interop::callback_future(function.clone(), vec![clorus_interop::callback_arg(clorus_interop::arg_of!(x1))])";
        assert_eq!(
            closure("f", &format!("{CLOSURE}1{RETURNING_FUTURE}")),
            format!("{{ let function: clorus_interop::Function = f; move |x1| {callback} }}")
        );
        assert_eq!(
            closure("f", &format!("{CLOSURE}1{ASYNC}")),
            format!("{{ let function: clorus_interop::Function = f; async move |x1| {callback}.await }}")
        );
        // An open argument is tried as each shape, beside the values it can be.
        let ways: Vec<String> = combinations(&[1], &Passing::default()).into_iter().map(|(_, t)| t[0].clone()).collect();
        assert!(ways.contains(&"i64".to_string()) && ways.contains(&format!("{CLOSURE}3")) && ways.contains(&format!("{CLOSURE}1{RETURNING_VALUE}")));
        assert!(ways.contains(&format!("{CLOSURE}2{RETURNING_FUTURE}")) && ways.contains(&format!("{CLOSURE}0{ASYNC}")));
        // As an argument: the function the value is, then the closure.
        let args = arguments("geo::twice", 2, &[1], &[format!("{CLOSURE}1")]);
        assert!(args[0].starts_with("{ let function: clorus_interop::Function = clorus_interop::arg_at(&clorus_interop::Arg::new(a1, 1, \"geo::twice\"))?;"), "{}", args[0]);
        assert_eq!(args[1], "clorus_interop::arg_at(&clorus_interop::Arg::new(a2, 2, \"geo::twice\"))?");
    }

    #[test]
    fn a_closure_in_a_box_or_behind_a_reference_is_wrapped_so() {
        // The wrapper of each closure trait object rustc may name.
        assert_eq!(closure_wrapper("Box<dyn Fn(i64) -> i64>"), Some("box"));
        assert_eq!(closure_wrapper("std::boxed::Box<dyn FnMut(i64) + Send + Sync>"), Some("box"));
        assert_eq!(closure_wrapper("Arc<dyn Fn(&str) -> bool + Send + Sync>"), Some("arc"));
        assert_eq!(closure_wrapper("std::rc::Rc<dyn FnOnce()>"), Some("rc"));
        assert_eq!(closure_wrapper("&dyn Fn(f64) -> f64"), Some("ref"));
        assert_eq!(closure_wrapper("&'a dyn for<'b> Fn(&'b str)"), Some("ref"));
        assert_eq!(closure_wrapper("&mut dyn FnMut(u8)"), Some("mut"));
        // Any other trait object, or a closure that is not one, is not.
        assert_eq!(closure_wrapper("Box<dyn Shape>"), None);
        assert_eq!(closure_wrapper("&dyn Shape"), None);
        assert_eq!(closure_wrapper("Box<i64>"), None);
        assert_eq!(closure_wrapper("fn(i64) -> i64"), None);
        assert!(is_fn_pointer("fn(i64) -> i64") && is_fn_pointer("unsafe extern \"C\" fn(u8)") && is_fn_pointer("for<'a> fn(&'a str)"));
        assert!(!is_fn_pointer("Box<dyn Fn(i64)>") && !is_fn_pointer("fnord"));
        // As rustc names one it cannot pass.
        let said = "the trait bound `Box<dyn Fn(i64) -> i64>: FromArg<'_>` is not satisfied";
        assert_eq!(unsatisfied_type(said).and_then(closure_wrapper), Some("box"));
        // Its closures are wrapped, of the plain shapes only.
        let passing = Passing { wrapped: BTreeMap::from([(1, "box")]), ..Passing::default() };
        let ways: Vec<String> = combinations(&[1], &passing).into_iter().map(|(_, t)| t[0].clone()).collect();
        assert!(ways.contains(&format!("{CLOSURE}box:1")) && ways.contains(&format!("{CLOSURE}box:0{RETURNING_VALUE}")));
        assert!(!ways.iter().any(|w| w == &format!("{CLOSURE}1") || w.ends_with(ASYNC) || w.ends_with(RETURNING_FUTURE)));
        assert!(ways.contains(&format!("{CLOSURE}box:1{RETURNING_PINNED}")));
        let pinned = closure("f", &format!("{CLOSURE}1{RETURNING_PINNED}"));
        assert!(pinned.contains("move |x1| Box::pin(clorus_interop::callback_future(function.clone(), vec!["), "{pinned}");
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}box:1")), format!("Box::new({})", closure("f", &format!("{CLOSURE}1"))));
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}mut:0")), format!("&mut {}", closure("f", &format!("{CLOSURE}0"))));
        assert_eq!(wrapped_closure("f", &format!("{CLOSURE}2")), closure("f", &format!("{CLOSURE}2")));
        // Read back from accepted types, as a settled method's entry is.
        let accepted = vec![vec!["i64".to_string(), format!("{CLOSURE}arc:2")]];
        assert_eq!(wrapped_among(&[1, 3], &accepted), BTreeMap::from([(3, "arc")]));
    }

    #[test]
    fn a_generic_argument_is_tried_as_the_types_rustc_names() {
        let said = "the trait bound `Point: From<!>` is not satisfied\n\
                    help: for that trait implementation, expected `(f64, f64)`, found `!`\n\
                    expected `f64`, found `!`; expected `&str`; expected `_`";
        // Not `!` or `_`, not one `PASSED_AS` tries anyway, not a reference.
        assert_eq!(named_types(said), vec!["(f64, f64)".to_string()]);
        let open = [1];
        let ways = combinations(&open, &Passing { named: named_types(said), ..Passing::default() });
        let named: Vec<(&str, &str)> =
            ways.iter().filter(|(k, _)| !["String", "Long", "Double", "Bool", CALLABLE.0, COLLECTED].contains(&k[0])).map(|(k, t)| (k[0], t[0].as_str())).collect();
        assert_eq!(named, vec![(ANY_KIND, "(f64, f64)"), ("Handle", "<copy>:(f64, f64)")]);
        // A named type takes any kind of value; a copy, a handle's value.
        let args = arguments("geo::Point::from", 1, &open, &["<copy>:Point"]);
        assert_eq!(args, vec![format!("clorus_interop::cloned::<Point>(&{ARG_NEW}1, 1, \"geo::Point::from\"))?")]);
        assert_eq!(named_among(&[vec!["<copy>:Point".to_string()], vec!["i64".to_string()]]), vec!["Point".to_string()]);
        let body = dispatching_body("f", &open, &[Arm::new(vec![ANY_KIND], vec!["Point".into()], "call()".into(), &open)]);
        assert!(body.contains("(_,) => call(),"), "{body}");
    }

    fn path_crate(dir: &Path, source: &str) -> RustDependency {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"geometry\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        fs::write(dir.join("src/lib.rs"), source).unwrap();
        RustDependency::from_spec(toml::Value::Table(
            [("path".to_string(), toml::Value::String(dir.to_string_lossy().into_owned()))].into_iter().collect(),
        ))
        .unwrap()
    }

    const ADAPTER: &str = r#"
#[no_mangle]
pub unsafe extern "C" fn clorus_test_area(w: clorus_interop::RawValue, h: clorus_interop::RawValue) -> clorus_interop::RawValue {
    clorus_interop::call(|| {
        use clorus_interop::IntoClorus;
        geometry::area(clorus_interop::arg(w)?, clorus_interop::arg(h)?).into_clorus()
    })
}
"#;

    type Adapter = unsafe extern "C" fn(clorus_interop::RawValue, clorus_interop::RawValue) -> clorus_interop::RawValue;

    /// Run the test `name`'s `body` in a process of its own, as a test
    /// loading a bridge must: a process loads one project's dependency
    /// library (see `load_dependencies`), and a test's project is its own.
    /// The test binary runs again for this one test.
    fn in_own_process(name: &str, body: impl FnOnce()) {
        const CHILD: &str = "CLORUS_BRIDGE_TEST_PROCESS";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return body();
        }
        let test = format!("{}::{name}", module_path!().split_once("::").map_or(module_path!(), |(_, path)| path));
        let output = Command::new(std::env::current_exe().unwrap())
            .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, name)
            .output()
            .expect("the test binary runs again");
        let printed = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && printed.contains("1 passed"), "{test}, in a process of its own:\n{printed}");
    }

    fn call(bridge: &Bridge, w: i64, h: i64) -> i64 {
        let _loaded = load(bridge).expect("the bridge loads");
        let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
        let adapter: libloading::Symbol<Adapter> = unsafe { library.get(b"clorus_test_area") }.unwrap();
        let (w, h) = (clorus_runtime::value::Value::long(w), clorus_runtime::value::Value::long(h));
        let raw = |v: *mut clorus_runtime::value::Value| clorus_interop::RawValue(v as *mut std::ffi::c_void);
        let result = unsafe { adapter(raw(w), raw(h)) }.0 as *mut clorus_runtime::value::Value;
        assert_eq!(unsafe { clorus_runtime::value::tag_of(result) }, clorus_runtime::value::ValueTag::Long);
        let n = unsafe { clorus_runtime::value::long_of(result) };
        for v in [w, h, result] {
            unsafe { clorus_runtime::value::clorus_release(v) };
        }
        n
    }

    #[test]
    fn builds_once_then_reuses_the_library_until_a_source_changes() {
        in_own_process("builds_once_then_reuses_the_library_until_a_source_changes", builds_once_then_reuses);
    }

    fn builds_once_then_reuses() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("clorus_test_area".into(), ADAPTER.into());
        let target = dir.path().join("target");

        let first = build(&spec, &target, false).expect("the bridge builds");
        assert!(first.built);
        assert_eq!(call(&first, 6, 7), 42);

        let again = build(&spec, &target, false).unwrap();
        assert!(!again.built, "nothing changed: Cargo is not run");
        assert_eq!(again, Bridge { built: false, ..first.clone() });

        // The adapters change: rebuilt, beside the first, on its crates.
        spec.adapters.insert("clorus_test_other".into(), ADAPTER.replace("clorus_test_area", "clorus_test_other"));
        let more = build(&spec, &target, false).unwrap();
        assert!(more.built && more.dynamic_lib != first.dynamic_lib && more.deps_lib == first.deps_lib);
        assert!(first.dynamic_lib.is_file(), "the first library is kept for whoever loaded it");
        assert_eq!(call(&more, 6, 7), 42);

        // The path dependency's source changes: its crates are another
        // library, which a process that loaded the first one refuses.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.path().join("geometry/src/lib.rs"), "pub fn area(w: i64, h: i64) -> i64 { w * h * 2 }\n").unwrap();
        let changed = build(&spec, &target, false).unwrap();
        assert!(changed.built && changed.deps_lib != first.deps_lib);
        let refused = load(&changed).err().expect("another dependency library is refused");
        assert!(refused.contains("restart it to use the new"), "{refused}");
    }

    #[test]
    fn a_change_only_a_dependency_reaches_rebuilds_as_a_fresh_build_would() {
        in_own_process("a_change_only_a_dependency_reaches_rebuilds_as_a_fresh_build_would", rebuilds_for_a_sibling);
    }

    /// The project depends on `geometry`, which depends on a sibling crate,
    /// `units`, by path: a change to `units` alone is a change of what the
    /// build and what `rustc` settled depend on.
    fn rebuilds_for_a_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let units = dir.path().join("units");
        fs::create_dir_all(units.join("src")).unwrap();
        fs::write(units.join("Cargo.toml"), "[package]\nname = \"units\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        fs::write(units.join("src/lib.rs"), "pub const SCALE: i64 = 1;\n").unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h * units::SCALE }\n");
        let manifest = dir.path().join("geometry/Cargo.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, format!("{text}\n[dependencies]\nunits = {{ path = \"../units\" }}\n")).unwrap();
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("clorus_test_area".into(), ADAPTER.into());
        let target = dir.path().join("target");

        let first = build(&spec, &target, false).expect("the bridge builds");
        assert_eq!(call(&first, 6, 7), 42);
        assert!(!build(&spec, &target, false).unwrap().built, "nothing changed: Cargo is not run");
        let settled_by = settling_key(&spec.dependencies, &target);

        fs::write(units.join("src/lib.rs"), "pub const SCALE: i64 = 2;\n").unwrap();
        assert_ne!(settling_key(&spec.dependencies, &target), settled_by, "what rustc settled is settled again");
        let changed = build(&spec, &target, false).unwrap();
        assert!(changed.built && changed.deps_lib != first.deps_lib, "the sibling's change is built: {changed:?}");
        let fresh = build(&spec, &dir.path().join("fresh"), false).unwrap();
        let names = |bridge: &Bridge| (bridge.dynamic_lib.file_name().map(ToOwned::to_owned), bridge.deps_lib.file_name().map(ToOwned::to_owned));
        assert_eq!(names(&changed), names(&fresh), "the warm build is the fresh one");
    }

    /// `value` printed as `pr-str` prints it; released.
    fn printed(value: *mut clorus_runtime::value::Value) -> String {
        let text = unsafe { clorus_runtime::string::clorus_pr_str(value) };
        let printed = unsafe { (*text).as_string().to_string() };
        unsafe { clorus_runtime::value::clorus_release(text) };
        unsafe { clorus_runtime::value::clorus_release(value) };
        printed
    }

    /// Call `call`'s adapter in the bridge `host` built last, with `args`
    /// (released after), and print what it returns.
    fn call_through(host: &BridgeHost, call: &clorus::RustCall, args: Vec<*mut clorus_runtime::value::Value>) -> String {
        let bridge = host.built().expect("built");
        let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
        let raw = |v: *mut clorus_runtime::value::Value| clorus_interop::RawValue(v as *mut std::ffi::c_void);
        let result = unsafe {
            match args.len() {
                1 => {
                    let f: libloading::Symbol<unsafe extern "C" fn(clorus_interop::RawValue) -> clorus_interop::RawValue> =
                        library.get(call.symbol.as_bytes()).unwrap();
                    f(raw(args[0]))
                }
                2 => {
                    type Two = unsafe extern "C" fn(clorus_interop::RawValue, clorus_interop::RawValue) -> clorus_interop::RawValue;
                    let f: libloading::Symbol<Two> = library.get(call.symbol.as_bytes()).unwrap();
                    f(raw(args[0]), raw(args[1]))
                }
                n => panic!("{n} arguments"),
            }
        };
        for arg in args {
            unsafe { clorus_runtime::value::clorus_release(arg) };
        }
        let result = result.0 as *mut clorus_runtime::value::Value;
        if unsafe { clorus_runtime::value::tag_of(result) } == clorus_runtime::value::ValueTag::Exception {
            return format!("raised {}", printed(result));
        }
        printed(result)
    }

    const SHAPES: &str = r#"
#[derive(Debug, PartialEq)]
pub struct Square(pub i64);
impl std::fmt::Display for Square {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "square {}", self.0) }
}
pub fn square(side: i64) -> Square { Square(side) }
pub fn area(s: &Square) -> i64 { s.0 * s.0 }
pub fn parse(text: &str) -> Result<Square, std::num::ParseIntError> { text.parse().map(Square) }
pub fn find(xs: Vec<i64>, x: i64) -> Option<Square> { xs.contains(&x).then(|| Square(x)) }
pub fn shout<S: AsRef<str>>(s: S) -> String { s.as_ref().to_uppercase() }
pub fn twice<N: Into<f64>>(n: N) -> f64 { n.into() * 2.0 }
"#;

    /// What a bridge depends on knows a local crate by its name and
    /// sources, not by where it is: the same project in two directories
    /// has the same key, a changed source another.
    #[test]
    fn a_copy_of_a_project_depends_on_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let key = |at: &str, source: &str| {
            let spec = BridgeSpec {
                dependencies: BTreeMap::from([("geometry".to_string(), path_crate(&dir.path().join(at), source))]),
                adapters: BTreeMap::new(),
                registrations: Vec::new(),
            };
            let manifest = cargo_toml(&spec, Uses::default()).unwrap();
            assert!(manifest.contains(at), "{manifest}");
            assert!(!unlocated(&spec, &manifest).contains(at), "{manifest}");
            dependencies_key(&spec, dir.path(), &manifest).unwrap()
        };
        assert_eq!(key("one/geometry", "pub fn f() {}\n"), key("two/geometry", "pub fn f() {}\n"));
        assert_ne!(key("one/geometry", "pub fn f() {}\n"), key("three/geometry", "pub fn g() {}\n"));
    }

    /// The project's crates are one Rust `dylib`, which each bridge library
    /// the JIT loads links, so each crate is in a process once; an
    /// executable's static library holds them itself.
    #[test]
    fn the_projects_crates_are_one_library_each_bridge_links() {
        let mut dependencies = BTreeMap::new();
        dependencies.insert("gpui-platform".to_string(), RustDependency::from_spec(toml::Value::String("0.1".to_string())).unwrap());
        let spec = BridgeSpec { dependencies, adapters: BTreeMap::new(), registrations: Vec::new() };
        let toml = cargo_toml(&spec, Uses::default()).unwrap();
        assert!(toml.contains("crate-type = [\"dylib\"]") && toml.contains("shared = [\"dep:clorus_deps\"]"), "{toml}");
        assert!(toml.contains("[dependencies.clorus_deps]\noptional = true\npackage = \"clorus_deps\"\npath = \"deps\""), "{toml}");
        let deps = deps_cargo_toml(&spec, Uses::default()).unwrap();
        assert!(deps.contains("name = \"clorus_deps\"") && deps.contains("crate-type = [\"dylib\"]") && deps.contains("gpui-platform"), "{deps}");
        assert_eq!(deps_lib_rs(&spec), "// Generated by clorus: the project's Rust crates, one copy per process.\n#![allow(warnings, clippy::all)]\npub extern crate gpui_platform;\npub extern crate clorus_interop;\n");
        let (lib, _) = lib_rs(&spec, Uses::default());
        assert!(lib.contains("#[cfg(feature = \"shared\")]\nextern crate clorus_deps;") && lib.contains("static CLORUS_LOADED_AT"), "{lib}");
        // The adapters find libstd and the dependency library, as the JIT
        // builds them; the dependency library is linked by its own name.
        let paths = [PathBuf::from("/std"), PathBuf::from("/deps")];
        let adapters = build_rs(&Linking { when: Some("shared"), run_paths: &paths, install_name: None, lenient: false });
        assert!(adapters.contains("if std::env::var_os(\"CARGO_FEATURE_SHARED\").is_some()"), "{adapters}");
        assert!(adapters.contains("-Wl,-rpath,/std") && adapters.contains("-Wl,-rpath,/deps"), "{adapters}");
        assert!(!adapters.contains("dynamic_lookup"), "the adapters are linked strictly: {adapters}");
        let library = build_rs(&Linking { when: None, run_paths: &paths[..1], install_name: Some("libclorus_deps_k.dylib"), lenient: true });
        if cfg!(target_os = "macos") {
            assert!(library.contains("-Wl,-install_name,@rpath/libclorus_deps_k.dylib"), "{library}");
            assert!(library.contains("-Wl,-undefined,dynamic_lookup"), "{library}");
        }
        assert_ne!(kept_deps(Path::new("/b"), "k1"), kept_deps(Path::new("/b"), "k2"));
    }

    #[test]
    fn async_calls_run_on_tokio_when_a_crate_depends_on_it() {
        let lock = |deps: &str| {
            format!(
                "version = 3\n\n[[package]]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\ndependencies = [\"clorus-interop\", \"web\"]\n\n\
                 [[package]]\nname = \"clorus-interop\"\nversion = \"0.1.0\"\ndependencies = [\"tokio\"]\n\n\
                 [[package]]\nname = \"web\"\nversion = \"0.1.0\"\ndependencies = [{deps}]\n\n\
                 [[package]]\nname = \"tokio\"\nversion = \"1.54.2\"\n"
            )
        };
        assert!(depends_on(&lock("\"tokio\""), "tokio"));
        assert!(depends_on(&lock("\"tokio 1.54.2\""), "tokio"));
        assert_eq!(Uses::of(&lock("\"futures-core 0.3.31\"")), Uses { streams: true, ..Uses::default() });
        assert_eq!(Uses::of(&lock("\"serde 1.0.230\"")), Uses { serde: true, ..Uses::default() });
        // Not a crate of the same prefix; not the interop crate's own.
        assert!(!depends_on(&lock("\"tokio-util\""), "tokio"));
        let interop = "version = 3\n\n[[package]]\nname = \"clorus-interop\"\nversion = \"0.1.0\"\ndependencies = [\"tokio\"]\n";
        assert!(!depends_on(interop, "tokio"));
        // The project's own dependency on it is one, as the bridge's lists it.
        let direct = format!("version = 3\n\n[[package]]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\ndependencies = [\"clorus-interop\", \"tokio\"]\n");
        assert!(depends_on(&direct, "tokio"));
        assert!(!depends_on("not a lock", "tokio"));
        let spec = BridgeSpec { dependencies: BTreeMap::new(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let tokio = Uses { tokio: true, ..Uses::default() };
        let (with, _) = lib_rs(&spec, tokio);
        assert!(with.contains("clorus_interop::run_on_tokio();"), "{with}");
        assert!(!lib_rs(&spec, Uses::default()).0.contains("tokio"));
        // One runtime per process: the interop crate's, which the
        // dependency library holds once.
        for toml in [cargo_toml(&spec, tokio).unwrap(), deps_cargo_toml(&spec, tokio).unwrap()] {
            assert!(toml.contains("features = [\"tokio\"]"), "{toml}");
        }
        assert!(!cargo_toml(&spec, Uses::default()).unwrap().contains("tokio"));
        let streams = cargo_toml(&spec, Uses { streams: true, ..Uses::default() }).unwrap();
        assert!(streams.contains("features = [\"streams\"]"), "{streams}");
        let all = cargo_toml(&spec, Uses { streams: true, serde: true, tokio: true }).unwrap();
        assert!(all.contains("features = [\"streams\", \"serde\", \"tokio\"]"), "{all}");
        assert!(needs_network("error: no matching package named `tokio` found\nnote: offline mode (via `--offline`)"));
        assert!(!needs_network("error[E0308]: mismatched types"));
    }

    #[test]
    fn with_serde_values_pass_as_their_data_and_values_return_as_data() {
        // A generic argument takes any value as its data, after every
        // other way; a struct's, read from the data; each combination is
        // tried again with the call's value settled as data.
        let plain = combinations(&[1], &Passing::default());
        let data = combinations(&[1], &Passing { data: true, ..Passing::default() });
        assert!(plain.iter().all(|(_, t)| !uses_data(std::slice::from_ref(t))));
        assert_eq!(data.len(), (plain.len() + AS_DATA.len()) * 2);
        let ways: Vec<&Vec<String>> = data.iter().map(|(_, t)| t).collect();
        assert_eq!(ways[plain.len()], &vec![AS_DATA[0].to_string()]);
        assert!(ways.iter().any(|t| t == &&vec![AS_DATA[1].to_string(), SETTLED.to_string()]));
        let copied = combinations(&[1], &Passing { copied: BTreeSet::from([1]), data: true, ..Passing::default() });
        let copied: Vec<Vec<String>> = copied.into_iter().map(|(_, t)| t).collect();
        assert_eq!(copied[..3], [vec![BY_COPY.to_string()], vec![READ.to_string()], vec![BY_TAKING.to_string()]]);
        assert_eq!(arguments("gpui::App.open_window", 1, &[1], &[BY_TAKING])[0], "clorus_interop::taken(&clorus_interop::Arg::new(a1, 1, \"gpui::App.open_window\"))?");
        assert_eq!(arguments("people::greet", 1, &[1], &[READ])[0], "clorus_interop::data::read(&clorus_interop::Arg::new(a1, 1, \"people::greet\"))?");
        // A settled call is wrapped, an unsettled one is not; nor are any
        // types beyond the arguments' named types.
        let call = clorus::RustCall::function("serde_json::from_str", 1);
        assert_eq!(call_expression::<&str>(&call, &[], &[SETTLED]), "clorus_interop::returned!(clorus_interop::data::settled(serde_json::from_str(clorus_interop::arg_at(&clorus_interop::Arg::new(a1, 1, \"serde_json::from_str\"))?)))");
        assert!(!call_expression::<&str>(&call, &[], &[]).contains("settled"));
        assert!(named_among(&[vec![READ.to_string(), SETTLED.to_string()], vec![AS_DATA[1].to_string()]]).is_empty());
        // With no argument to tell apart, the one way is the body.
        let arm = Arm::new(Vec::new(), vec![SETTLED.into()], "call()".into(), &[]);
        assert_eq!(dispatching_body("f", &[], &[arm]), "call()");
    }

    #[test]
    fn a_host_builds_the_calls_a_program_makes_and_settles_generic_ones() {
        in_own_process("a_host_builds_the_calls_a_program_makes_and_settles_generic_ones", || {
            let dir = tempfile::tempdir().unwrap();
            let geometry = path_crate(&dir.path().join("geometry"), SHAPES);
            let dependencies: BTreeMap<String, RustDependency> = [("geometry".to_string(), geometry)].into_iter().collect();
            let target = dir.path().join("target");
            let mut host = BridgeHost::new(dependencies.clone(), target.clone(), false);

            let calls: Vec<clorus::RustCall> = [("square", 1), ("area", 1), ("parse", 1), ("find", 2), ("shout", 1), ("twice", 1)]
                .iter()
                .map(|(name, arity)| clorus::RustCall::function(&format!("geometry::{name}"), *arity))
                .collect();
            host.add(&calls).expect("the calls build");
            let by = |name: &str| calls.iter().find(|c| c.path == format!("geometry::{name}")).unwrap();
            let long = clorus_runtime::value::Value::long;
            let string = clorus_runtime::value::Value::string;

            // A Rust value with no Clojure meaning is a handle: printed as an
            // object, its Display as its text; passed back by reference.
            let square = |side| {
                let bridge = host.built().unwrap();
                let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
                let f: libloading::Symbol<unsafe extern "C" fn(clorus_interop::RawValue) -> clorus_interop::RawValue> =
                    unsafe { library.get(by("square").symbol.as_bytes()) }.unwrap();
                let side = long(side);
                let result = unsafe { f(clorus_interop::RawValue(side as *mut std::ffi::c_void)) }.0 as *mut clorus_runtime::value::Value;
                unsafe { clorus_runtime::value::clorus_release(side) };
                result
            };
            assert!(call_through(&host, by("square"), vec![long(3)]).contains("\"square 3\""));
            assert_eq!(call_through(&host, by("area"), vec![square(4)]), "16");
            // Ok's value and Some's are returned as any value is; Err raises,
            // None is nil.
            assert!(call_through(&host, by("parse"), vec![string("7")]).contains("\"square 7\""));
            let raised = call_through(&host, by("parse"), vec![string("x")]);
            assert!(raised.starts_with("raised") && raised.contains("invalid digit found in string"), "{raised}");
            let vector = |items: &[i64]| {
                let items: Vec<_> = items.iter().map(|n| long(*n)).collect();
                let vector = unsafe { clorus_runtime::collections::clorus_vector_of(items.as_ptr(), items.len() as u32) };
                for item in items {
                    unsafe { clorus_runtime::value::clorus_release(item) };
                }
                vector
            };
            assert!(call_through(&host, by("find"), vec![vector(&[1, 2]), long(2)]).contains("square 2"));
            assert_eq!(call_through(&host, by("find"), vec![vector(&[1, 2]), long(5)]), "nil");
            // Generic: a value is passed as the first type its kind can be
            // that the function accepts.
            assert_eq!(call_through(&host, by("shout"), vec![string("hi")]), "\"HI\"");
            let raised = call_through(&host, by("shout"), vec![long(1)]);
            assert!(raised.starts_with("raised") && raised.contains("geometry::shout: argument 1 must be a string"), "{raised}");
            assert_eq!(call_through(&host, by("twice"), vec![long(4)]), "8.0");
            assert_eq!(call_through(&host, by("twice"), vec![clorus_runtime::value::Value::double(1.5)]), "3.0");
            let raised = call_through(&host, by("area"), vec![long(4)]);
            assert!(raised.starts_with("raised") && raised.contains("geometry::area: argument 1: expected a geometry::Square"), "{raised}");

            // The next run starts with these calls, settled, and finds them
            // built: Cargo does not run.
            let mut next = BridgeHost::new(dependencies, target, false);
            next.add(&[]).unwrap();
            assert!(!next.built().unwrap().built, "the same calls: Cargo is not run");
            assert_eq!(call_through(&next, by("shout"), vec![string("again")]), "\"AGAIN\"");
        });
    }

    #[test]
    fn a_call_rust_rejects_names_the_call_and_says_why() {
        in_own_process("a_call_rust_rejects_names_the_call_and_says_why", || {
            let dir = tempfile::tempdir().unwrap();
            let geometry = path_crate(&dir.path().join("geometry"), SHAPES);
            let mut host = BridgeHost::new([("geometry".to_string(), geometry)].into_iter().collect(), dir.path().join("target"), false);
            let said = |errors: Vec<clorus::RustCallError>| errors.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n");
            let error = said(host.add(&[clorus::RustCall::function("geometry::volume", 1)]).unwrap_err());
            assert!(error.starts_with("geometry::volume cannot be called with 1 argument: cannot find function `volume`"), "{error}");
            let error = said(host.add(&[clorus::RustCall::function("geometry::area", 2)]).unwrap_err());
            assert!(error.contains("geometry::area cannot be called with 2 arguments"), "{error}");
            assert!(error.contains("takes 1 argument"), "{error}");
            // A rejected call is forgotten: the rest still build.
            host.add(&[clorus::RustCall::function("geometry::square", 1)]).expect("builds");
        });
    }

    /// A call whose closure returns a value of a type that breaks the
    /// call's bound says so, naming the type and the bound: what `rustc`
    /// said of the way the program's code says, not of the closure's type
    /// before it was known (`!`).
    #[test]
    fn a_closure_returning_a_type_the_bound_refuses_names_both() {
        in_own_process("a_closure_returning_a_type_the_bound_refuses_names_both", || {
            let dir = tempfile::tempdir().unwrap();
            let geometry = path_crate(
                &dir.path().join("geometry"),
                "pub struct Badge;\npub struct Plain;\nimpl Plain { pub fn new() -> Self { Plain } }\n\
                 pub trait Screen { fn title(&self) -> String; }\n\
                 impl Screen for Badge { fn title(&self) -> String { String::new() } }\n\
                 pub fn open<T: Screen + 'static>(build: impl FnOnce() -> T) -> String { build().title() }\n",
            );
            let mut host = BridgeHost::new([("geometry".to_string(), geometry)].into_iter().collect(), dir.path().join("target"), false);
            let returns = vec![clorus::ClosureReturn { arg: 1, params: 0, returned: clorus::Returned::Type("geometry::Plain".to_string()) }];
            let call = clorus::RustCall::function("geometry::open", 1).returning(returns);
            let error = host.add(&[call]).unwrap_err().into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n");
            assert!(error.starts_with("geometry::open cannot be called with 1 argument"), "{error}");
            assert!(error.contains("`Plain: Screen` is not satisfied"), "{error}");
            assert!(!error.contains("`!`"), "{error}");
        });
    }

    #[test]
    fn a_call_into_a_crate_the_project_does_not_depend_on_says_to_add_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = BridgeHost::new(BTreeMap::new(), dir.path().join("target"), false);
        let errors = host.add(&[clorus::RustCall::function("serde_json::to_string", 1)]).unwrap_err();
        assert_eq!(
            errors[0].message,
            "serde_json::to_string cannot be called: `serde_json` is not a Rust dependency of this project; add it with `clorus add serde_json`"
        );
        // Nothing was built for it, and the standard library needs no dependency.
        assert!(!bridge_dir(&dir.path().join("target")).exists());
        assert!(crate_of(&clorus::RustCall::function("std::env::var", 1)).is_none());
    }

    #[test]
    fn a_type_rustc_could_not_infer_is_told_from_one_it_named() {
        assert_eq!(unsatisfied_type("the trait bound `Point: FromArg<'_>` is not satisfied"), Some("Point"));
        assert_eq!(unsatisfied_type("the trait bound `Result<_, _>: FromArg<'_>` is not satisfied"), Some("Result<_, _>"));
        assert_eq!(unsatisfied_type("the trait bound `HashMap<K, V>: Foo` is not satisfied"), Some("HashMap<K, V>"));
        assert!(uninferred("Result<_, _>") && uninferred("_") && uninferred("!"));
        assert!(!uninferred("my_crate::Point_3d") && !uninferred("Point"));
        assert!(!uninferred("Context<'_, Point>") && uninferred("Context<'_, _>"));
    }

    #[test]
    fn a_missing_toolchain_says_what_to_install() {
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        let said = cannot_run("cargo", &missing);
        assert!(said.contains("calling Rust needs Cargo and rustc") && said.contains("https://rustup.rs"), "{said}");
        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(cannot_run("rustc", &other).starts_with("cannot run rustc: "));
    }

    #[test]
    fn an_adapter_rustc_rejects_is_reported_with_rustcs_error() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("bad".into(), "#[no_mangle] pub extern \"C\" fn bad() { geometry::volume(); }".into());
        let error = build(&spec, &dir.path().join("target"), false).unwrap_err();
        let said = &error.adapters["bad"].said;
        assert!(said.contains("volume"), "{error:?}");
        assert!(!said.contains("#[no_mangle]"), "the generated code is not shown: {said}");
    }
}
